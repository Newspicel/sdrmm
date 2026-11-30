use sdrmm_device::DeviceError;

use crate::{
    CaptureRuntime, Engine, EngineError, dc_block, lock_runtime,
    scanner::sweep::{fault_handler, rebuild_channels, swap_runtime},
};

impl Engine {
    /// Restarts the capture on the same radio. A failure once the radio is released faults the
    /// set, since nothing holds the radio any more.
    pub(crate) fn restart_lanes(&self, ds: u32) -> Result<(), EngineError> {
        let (runtime, settings, blocking, receive) = {
            let inner = self.lock();
            let state = inner
                .device_sets
                .get(&ds)
                .ok_or(EngineError::DeviceSetNotFound(ds))?;
            (
                state.runtime.clone(),
                state.settings.clone(),
                dc_block(&state.capabilities, &state.settings),
                state.radio_use.receives(),
            )
        };
        let handover = self.prepare_handover(ds);
        let (device, taps) = {
            let mut current = lock_runtime(&runtime);
            let taps = current.taps();
            (current.release_device(), taps)
        };
        let device = device
            .ok_or_else(|| EngineError::Device(DeviceError::Io("the radio is down".to_string())))?;
        let restarted = CaptureRuntime::start_with_taps(
            device,
            &settings,
            blocking,
            &taps,
            receive,
            fault_handler(self, ds),
        )
        .map_err(EngineError::from)
        .and_then(|receiving| swap_runtime(self, ds, receiving, handover));
        if let Err(error) = &restarted {
            self.mark_device_fault(ds, DeviceError::Io(format!("lane restart: {error}")));
        }
        rebuild_channels(self, ds, restarted?);
        Ok(())
    }
}
