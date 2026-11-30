use std::{sync::mpsc, time::Duration};

use crate::{DeviceError, RxSink, SdrDevice, SweepBand, SweepPlan, SweepSink};

const DEADLINE: Duration = Duration::from_secs(5);
const PUSH_PANIC: &str = "a sink push panicked on purpose";

/// Asserts that `device` faults its sinks when a push panics: every receive lane, and its sweep
/// when it sweeps. A device whose thread dies quietly leaves the sinks waiting and fails here.
pub fn assert_push_panic_faults(name: &str, device: &mut dyn SdrDevice) {
    let (tx, rx) = mpsc::channel();
    let lanes = device.capabilities().rx_streams;
    if lanes > 0 {
        let sinks = (0..lanes)
            .map(|_| RxSink::with_fatal_handler(|_, _| panic!("{PUSH_PANIC}"), reporter(&tx)))
            .collect();
        device
            .rx_start(sinks)
            .unwrap_or_else(|error| panic!("{name}: rx_start: {error}"));
        expect_fault(name, "receive", &rx);
        device.rx_stop();
    }
    if let Some(plan) = sweep_plan(device) {
        let sink = SweepSink::with_fatal_handler(|_, _| panic!("{PUSH_PANIC}"), reporter(&tx));
        device
            .sweep_start(&plan, sink)
            .unwrap_or_else(|error| panic!("{name}: sweep_start: {error}"));
        expect_fault(name, "sweep", &rx);
        device.sweep_stop();
    }
}

fn reporter(tx: &mpsc::Sender<String>) -> impl FnOnce(DeviceError) + Send + 'static {
    let tx = tx.clone();
    move |error| {
        let _ = tx.send(error.to_string());
    }
}

fn expect_fault(name: &str, stream: &str, rx: &mpsc::Receiver<String>) {
    let fault = rx
        .recv_timeout(DEADLINE)
        .unwrap_or_else(|_| panic!("{name}: a panicking {stream} push left the sinks unfaulted"));
    assert!(
        fault.contains("panicked") && fault.contains(PUSH_PANIC),
        "{name}: {fault}"
    );
}

fn sweep_plan(device: &dyn SdrDevice) -> Option<SweepPlan> {
    let capabilities = device.capabilities();
    if !capabilities.hardware_sweep {
        return None;
    }
    let range = capabilities.freq_ranges.first()?;
    let rate = capabilities.sample_rates.first().copied().unwrap_or(2e6);
    let start_hz = range.min + rate;
    let band = SweepBand {
        start_hz,
        stop_hz: (start_hz + 4.0 * rate).min(range.max),
    };
    Some(SweepPlan::new(vec![band], rate))
}
