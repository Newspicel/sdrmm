use sdrmm_device::DeviceError;

use crate::{
    CaptureRuntime, Engine, EngineError, dc_block, lock_runtime,
    scanner::sweep::{fault_handler, rebuild_channels, swap_runtime},
};

impl Engine {
    /// Restarts the capture on the same radio. A failure once the radio is released faults the
    /// set, since nothing holds the radio any more; its sinks then wait for it to come back.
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
        );
        let receiving = match restarted {
            Ok(receiving) => receiving,
            Err(error) => {
                let fault = DeviceError::Io(format!("lane restart: {error}"));
                self.fault_holding(ds, fault, handover);
                return Err(error.into());
            }
        };
        let feeds = swap_runtime(self, ds, receiving, handover)?;
        rebuild_channels(self, ds, feeds);
        Ok(())
    }
}
