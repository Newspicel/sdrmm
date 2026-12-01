use std::{
    cell::UnsafeCell,
    panic::{AssertUnwindSafe, catch_unwind},
};

use sdrmm_device::{DeviceError, FatalHandle, LaneEvent, RxSink, Sample, SweepSink, panic_text};

use crate::abi::{EventV1, Handle, Str, decode_error};

/// A host sink lent to a plugin. The plugin feeds `sink` from one thread at a time, and may
/// fail it from any other, which is why failure goes through the shared `fatal` handle.
struct Lent<S> {
    sink: UnsafeCell<S>,
    fatal: FatalHandle,
}

fn lent<S>(sink: S, fatal: FatalHandle) -> Handle {
    Box::into_raw(Box::new(Lent {
        sink: UnsafeCell::new(sink),
        fatal,
    }))
    .cast()
}

pub(crate) fn lend(sink: RxSink) -> Handle {
    let fatal = sink.fatal_handle();
    lent(sink, fatal)
}

pub(crate) fn lend_sweep(sink: SweepSink) -> Handle {
    let fatal = sink.fatal_handle();
    lent(sink, fatal)
}

/// Runs `call` on the lent sink behind `ctx`, which the plugin feeds from one thread at a time
/// until it releases it. A panic stays on this side of the boundary and fails the stream.
fn with_lent<S>(ctx: Handle, call: impl FnOnce(&mut S)) {
    let lent = unsafe { &*ctx.cast::<Lent<S>>() };
    if let Err(payload) = catch_unwind(AssertUnwindSafe(|| call(unsafe { &mut *lent.sink.get() })))
    {
        let error = DeviceError::Io(format!("the host sink panicked: {}", panic_text(&*payload)));
        let _ = catch_unwind(AssertUnwindSafe(|| lent.fatal.fail(error)));
    }
}

fn fail_lent<S>(ctx: Handle, code: u32, message: Str) {
    let lent = unsafe { &*ctx.cast::<Lent<S>>() };
    let error = decode_error(code, unsafe { message.text() }.into_owned());
    let _ = catch_unwind(AssertUnwindSafe(|| lent.fatal.fail(error)));
}

fn release_lent<S>(ctx: Handle) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        drop(unsafe { Box::from_raw(ctx.cast::<Lent<S>>()) });
    }));
}

pub(super) extern "C" fn samples(ctx: Handle, samples: *const Sample, len: usize) {
    with_lent(ctx, |sink: &mut RxSink| {
        let samples = if samples.is_null() {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(samples, len) }
        };
        sink.push(samples);
    });
}

pub(super) extern "C" fn event(ctx: Handle, event: EventV1) {
    with_lent(ctx, |sink: &mut RxSink| match event.decode(sink.index()) {
        Some(LaneEvent::Mark { mark, .. }) => sink.mark(mark),
        Some(LaneEvent::Uncertain {
            error,
            scope,
            cause,
            ..
        }) => sink.realigned(cause, error, scope),
        Some(LaneEvent::HardwareTime { ns, .. }) => sink.stamp_hardware(ns),
        Some(LaneEvent::Deaf { samples, .. }) => sink.deaf(samples),
        None => tracing::warn!(
            kind = event.kind,
            "a device plugin sent a lane event this host does not know"
        ),
    });
}

pub(super) extern "C" fn dropped(ctx: Handle, samples: u64) {
    with_lent(ctx, |sink: &mut RxSink| sink.dropped(samples));
}

pub(super) extern "C" fn fail(ctx: Handle, code: u32, message: Str) {
    fail_lent::<RxSink>(ctx, code, message);
}

pub(super) extern "C" fn release(ctx: Handle) {
    release_lent::<RxSink>(ctx);
}

pub(super) extern "C" fn sweep_push(
    ctx: Handle,
    center_hz: f64,
    samples: *const Sample,
    len: usize,
) {
    with_lent(ctx, |sink: &mut SweepSink| {
        let samples = if samples.is_null() {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(samples, len) }
        };
        sink.push(center_hz, samples);
    });
}

pub(super) extern "C" fn sweep_fail(ctx: Handle, code: u32, message: Str) {
    fail_lent::<SweepSink>(ctx, code, message);
}

pub(super) extern "C" fn sweep_release(ctx: Handle) {
    release_lent::<SweepSink>(ctx);
}
