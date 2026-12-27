//! The native `dsp` kernels a plugin imports, working on the plugin's own memory.

use num_complex::Complex;
use sdrmm_dsp::{Decimator, FracResampler, math::fft::Transform};
use sdrmm_wire::plugin::{IMPORT_MODULE, import};
use wasmtime::{Caller, Linker, Memory, StoreLimits};

use crate::{
    PluginError,
    engine::{KERNEL_LIMIT, limits},
    samples::{SAMPLE_BYTES, floats, read_samples, write_samples},
};

const MAX_KERNELS: usize = 64;
const MAX_TAPS: usize = 1 << 16;
const MAX_FFT: usize = 1 << 22;
/// Samples one call may take or give.
const MAX_CALL: usize = 1 << 22;
/// Tap products one call may compute. The epoch deadline cannot stop native code, so this keeps
/// a call well inside it.
const MAX_WORK: usize = 1 << 30;
/// Branch length of a resampler that keeps the rate, rounded up; a lower ratio divides it.
const RESAMPLER_TAPS: f64 = 64.0;
/// Rounding error taken off a resampler's output count, so an even ratio needs no spare sample.
const COUNT_SLACK: f64 = 1e-6;

enum Kernel {
    Fir {
        filter: Decimator,
        taps: usize,
    },
    Fft(Transform),
    Resampler {
        inner: Box<FracResampler>,
        ratio: f64,
        taps: usize,
    },
}

impl Kernel {
    /// The most samples `input` samples can yield and the taps behind each, `None` for a kernel
    /// that does not stream.
    fn yields(&self, input: usize) -> Option<(usize, usize)> {
        match self {
            Self::Fir { filter, taps } => Some((input.div_ceil(filter.factor()), *taps)),
            Self::Resampler { ratio, taps, .. } => {
                let count = (input as f64 * ratio - COUNT_SLACK).ceil();
                Some((count as usize, *taps))
            }
            Self::Fft(_) => None,
        }
    }
}

/// A kernel and the host memory it is charged for.
struct Held {
    kernel: Kernel,
    bytes: usize,
}

/// An upper bound on what a filter claims: per tap its plan and delay line, per phase the
/// line's slack.
const fn fir_bytes(taps: usize, decimation: usize) -> usize {
    taps * 128 + decimation * 1024 + (32 << 10)
}

/// An upper bound on what a resampler claims, its design included: 128 branches, their slopes
/// and the prototype they are cut from.
const fn resampler_bytes(taps: usize) -> usize {
    taps * 1600 + (32 << 10)
}

/// An upper bound on what a transform claims. A length with a large prime factor runs as a
/// convolution of up to four times its size.
fn fft_bytes(len: usize) -> usize {
    let mut rest = len;
    let mut prime = 2;
    while prime <= 7 {
        while rest.is_multiple_of(prime) {
            rest /= prime;
        }
        prime += 1;
    }
    let buffers = if rest == 1 { 4 } else { 16 };
    len * buffers * SAMPLE_BYTES
}

/// What a plugin instance holds on the host side.
pub(crate) struct HostState {
    kernels: Vec<Option<Held>>,
    input: Vec<Complex<f32>>,
    output: Vec<Complex<f32>>,
    pub(crate) plugin: String,
    pub(crate) limits: StoreLimits,
}

impl HostState {
    pub(crate) fn new(plugin: &str) -> Self {
        Self {
            kernels: Vec::new(),
            input: Vec::new(),
            output: Vec::new(),
            plugin: plugin.to_owned(),
            limits: limits(),
        }
    }

    /// Makes a kernel of at most `bytes` once the instance has a slot and the memory for it.
    fn add(&mut self, bytes: usize, make: impl FnOnce() -> Kernel) -> i32 {
        let buffers = (self.input.capacity() + self.output.capacity()) * SAMPLE_BYTES;
        if self.held() + buffers + bytes > KERNEL_LIMIT {
            return -1;
        }
        let slot = self.kernels.iter().position(Option::is_none);
        let index = match slot {
            Some(free) => free,
            None if self.kernels.len() < MAX_KERNELS => {
                self.kernels.push(None);
                self.kernels.len() - 1
            }
            None => return -1,
        };
        self.kernels[index] = Some(Held {
            kernel: make(),
            bytes,
        });
        i32::try_from(index).unwrap_or(-1)
    }

    /// What the instance's kernels are charged for.
    fn held(&self) -> usize {
        self.kernels.iter().flatten().map(|held| held.bytes).sum()
    }

    /// The most samples a kernel answers `input` samples with, `None` when one call may not do
    /// that much or the caller has no `room` for it.
    fn answer(&self, handle: i32, input: usize, room: usize) -> Option<usize> {
        let index = usize::try_from(handle).ok()?;
        let (most, taps) = self.kernels.get(index)?.as_ref()?.kernel.yields(input)?;
        let work = most.saturating_mul(taps);
        (input <= MAX_CALL && most <= room.min(MAX_CALL) && work <= MAX_WORK).then_some(most)
    }

    /// Empties the sample buffers and grows them to what a call needs, if the budget allows.
    fn make_room(&mut self, input: usize, output: usize) -> bool {
        let samples = input.max(self.input.capacity()) + output.max(self.output.capacity());
        if self.held() + samples * SAMPLE_BYTES > KERNEL_LIMIT {
            return false;
        }
        self.input.clear();
        self.input.reserve_exact(input);
        self.output.clear();
        self.output.reserve_exact(output);
        true
    }
}

fn memory(caller: &mut Caller<'_, HostState>) -> Option<Memory> {
    caller.get_export("memory")?.into_memory()
}

fn span(ptr: u32, len: u32, unit: usize, total: usize) -> Option<std::ops::Range<usize>> {
    let start = usize::try_from(ptr).ok()?;
    let bytes = usize::try_from(len).ok()?.checked_mul(unit)?;
    let end = start.checked_add(bytes)?;
    (end <= total).then_some(start..end)
}

/// Runs a streaming kernel on the samples at `in_ptr` and writes the results to `out_ptr`;
/// returns how many were written, or -1 for a bad handle, a range outside the memory, more
/// results than `out_cap` holds or more work than one call may do.
fn stream(
    caller: &mut Caller<'_, HostState>,
    handle: i32,
    (in_ptr, in_len): (u32, u32),
    (out_ptr, out_cap): (u32, u32),
) -> i32 {
    let Some(memory) = memory(caller) else {
        return -1;
    };
    let (data, state) = memory.data_and_store_mut(caller);
    let total = data.len();
    let (Some(input), Some(output)) = (
        span(in_ptr, in_len, SAMPLE_BYTES, total),
        span(out_ptr, out_cap, SAMPLE_BYTES, total),
    ) else {
        return -1;
    };
    let Some(most) = state.answer(handle, in_len as usize, out_cap as usize) else {
        return -1;
    };
    if !state.make_room(in_len as usize, most + 1) {
        return -1;
    }
    let HostState {
        kernels,
        input: scratch_in,
        output: scratch_out,
        ..
    } = state;
    read_samples(&data[input], scratch_in);
    match kernel_of(kernels, handle) {
        Some(Kernel::Fir { filter, .. }) => filter.process(scratch_in, scratch_out),
        Some(Kernel::Resampler { inner, .. }) => inner.process(scratch_in, scratch_out),
        Some(Kernel::Fft(_)) | None => return -1,
    }
    if scratch_out.len() > out_cap as usize {
        return -1;
    }
    write_samples(scratch_out, &mut data[output]);
    i32::try_from(scratch_out.len()).unwrap_or(-1)
}

fn kernel_of(kernels: &mut [Option<Held>], handle: i32) -> Option<&mut Kernel> {
    let index = usize::try_from(handle).ok()?;
    kernels
        .get_mut(index)?
        .as_mut()
        .map(|held| &mut held.kernel)
}

fn fir_new(
    mut caller: Caller<'_, HostState>,
    taps_ptr: u32,
    taps_len: u32,
    decimation: u32,
) -> i32 {
    let Some(memory) = memory(&mut caller) else {
        return -1;
    };
    let (data, state) = memory.data_and_store_mut(&mut caller);
    let Some(range) = span(taps_ptr, taps_len, 4, data.len()) else {
        return -1;
    };
    if taps_len as usize > MAX_TAPS || decimation == 0 || decimation > taps_len {
        return -1;
    }
    let (count, decimation) = (taps_len as usize, decimation as usize);
    state.add(fir_bytes(count, decimation), || {
        let taps: Vec<f32> = floats(&data[range]).collect();
        Kernel::Fir {
            filter: Decimator::new(&taps, decimation),
            taps: count,
        }
    })
}

fn fft_new(mut caller: Caller<'_, HostState>, len: u32, inverse: u32) -> i32 {
    let len = len as usize;
    if len == 0 || len > MAX_FFT {
        return -1;
    }
    caller.data_mut().add(fft_bytes(len), || {
        Kernel::Fft(if inverse == 0 {
            Transform::forward(len)
        } else {
            Transform::inverse(len)
        })
    })
}

fn fft_run(mut caller: Caller<'_, HostState>, handle: i32, ptr: u32, len: u32) -> i32 {
    let Some(memory) = memory(&mut caller) else {
        return -1;
    };
    let (data, state) = memory.data_and_store_mut(&mut caller);
    let Some(range) = span(ptr, len, SAMPLE_BYTES, data.len()) else {
        return -1;
    };
    let fits = matches!(
        kernel_of(&mut state.kernels, handle),
        Some(Kernel::Fft(transform)) if transform.len() == len as usize
    );
    if !fits || !state.make_room(len as usize, 0) {
        return -1;
    }
    let HostState { kernels, input, .. } = state;
    let Some(Kernel::Fft(transform)) = kernel_of(kernels, handle) else {
        return -1;
    };
    read_samples(&data[range.clone()], input);
    transform.process(input);
    write_samples(input, &mut data[range]);
    0
}

fn resampler_new(mut caller: Caller<'_, HostState>, ratio: f64) -> i32 {
    if !import::RESAMPLER_RATIOS.contains(&ratio) {
        return -1;
    }
    let taps = (RESAMPLER_TAPS / ratio.min(1.0)).ceil() as usize;
    caller
        .data_mut()
        .add(resampler_bytes(taps), || Kernel::Resampler {
            inner: Box::new(FracResampler::new(ratio)),
            ratio,
            taps,
        })
}

fn kernel_drop(mut caller: Caller<'_, HostState>, handle: i32) {
    if let Ok(index) = usize::try_from(handle)
        && let Some(slot) = caller.data_mut().kernels.get_mut(index)
    {
        *slot = None;
    }
}

fn log(mut caller: Caller<'_, HostState>, _level: u32, ptr: u32, len: u32) {
    let Some(memory) = memory(&mut caller) else {
        return;
    };
    let data = memory.data(&caller);
    let Some(range) = span(ptr, len, 1, data.len()) else {
        return;
    };
    let line = String::from_utf8_lossy(&data[range]);
    tracing::info!(plugin = %caller.data().plugin, "{line}");
}

pub(crate) fn link(linker: &mut Linker<HostState>) -> Result<(), PluginError> {
    let m = IMPORT_MODULE;
    linker
        .func_wrap(m, import::LOG, log)
        .and_then(|l| l.func_wrap(m, import::FIR_NEW, fir_new))
        .and_then(|l| {
            l.func_wrap(
                m,
                import::FIR_PROCESS,
                |mut c: Caller<'_, HostState>, h: i32, ip: u32, il: u32, op: u32, oc: u32| {
                    stream(&mut c, h, (ip, il), (op, oc))
                },
            )
        })
        .and_then(|l| l.func_wrap(m, import::FFT_NEW, fft_new))
        .and_then(|l| l.func_wrap(m, import::FFT_RUN, fft_run))
        .and_then(|l| l.func_wrap(m, import::RESAMPLER_NEW, resampler_new))
        .and_then(|l| {
            l.func_wrap(
                m,
                import::RESAMPLER_PROCESS,
                |mut c: Caller<'_, HostState>, h: i32, ip: u32, il: u32, op: u32, oc: u32| {
                    stream(&mut c, h, (ip, il), (op, oc))
                },
            )
        })
        .and_then(|l| l.func_wrap(m, import::KERNEL_DROP, kernel_drop))
        .map(|_| ())
        .map_err(|error| PluginError::Link(error.to_string()))
}

#[cfg(test)]
mod tests {
    use wasmtime::{Instance, Module, Store, WasmParams};

    use super::*;
    use crate::engine::engine;

    const OUT: u32 = 32 << 20;

    const GUEST: &str = r#"(module
  (import "sdrmm" "fir_new" (func $fir_new (param i32 i32 i32) (result i32)))
  (import "sdrmm" "fir_process" (func $stream (param i32 i32 i32 i32 i32) (result i32)))
  (import "sdrmm" "fft_new" (func $fft_new (param i32 i32) (result i32)))
  (import "sdrmm" "fft_run" (func $fft_run (param i32 i32 i32) (result i32)))
  (import "sdrmm" "resampler_new" (func $resampler_new (param f64) (result i32)))
  (import "sdrmm" "kernel_drop" (func $kernel_drop (param i32)))
  (memory (export "memory") 1032)
  (func (export "fir_new") (param i32 i32 i32) (result i32)
    (call $fir_new (local.get 0) (local.get 1) (local.get 2)))
  (func (export "stream") (param i32 i32 i32 i32 i32) (result i32)
    (call $stream (local.get 0) (local.get 1) (local.get 2) (local.get 3) (local.get 4)))
  (func (export "fft_new") (param i32 i32) (result i32)
    (call $fft_new (local.get 0) (local.get 1)))
  (func (export "fft_run") (param i32 i32 i32) (result i32)
    (call $fft_run (local.get 0) (local.get 1) (local.get 2)))
  (func (export "resampler_new") (param f64) (result i32)
    (call $resampler_new (local.get 0)))
  (func (export "kernel_drop") (param i32) (result i32)
    (call $kernel_drop (local.get 0))
    i32.const 0))"#;

    struct Rig {
        store: Store<HostState>,
        instance: Instance,
    }

    impl Rig {
        fn new() -> Self {
            let engine = engine().unwrap();
            let module = Module::new(engine, GUEST).unwrap();
            let mut linker = Linker::new(engine);
            link(&mut linker).unwrap();
            let mut store = Store::new(engine, HostState::new("rig"));
            store.set_epoch_deadline(1 << 30);
            let instance = linker.instantiate(&mut store, &module).unwrap();
            let memory = instance.get_memory(&mut store, "memory").unwrap();
            memory.data_mut(&mut store)[..MAX_TAPS * 4].fill(0x3c);
            Self { store, instance }
        }

        fn call<P: WasmParams>(&mut self, name: &str, params: P) -> i32 {
            self.instance
                .get_typed_func::<P, i32>(&mut self.store, name)
                .unwrap()
                .call(&mut self.store, params)
                .unwrap()
        }

        fn stream(&mut self, handle: i32, len: u32, cap: u32) -> i32 {
            self.call("stream", (handle, 0u32, len, OUT, cap))
        }
    }

    #[test]
    fn a_ratio_out_of_range_is_refused() {
        let mut rig = Rig::new();
        for ratio in [f64::NAN, -1.0, 0.0, 1e-300, 1e-9, 1e9, f64::INFINITY] {
            assert_eq!(rig.call("resampler_new", ratio), -1, "{ratio}");
        }
        for ratio in [0.024, 0.317, 1.0, 1.7] {
            assert!(rig.call("resampler_new", ratio) >= 0, "{ratio}");
        }
    }

    #[test]
    fn a_decimation_past_the_taps_is_refused() {
        let mut rig = Rig::new();
        assert_eq!(rig.call("fir_new", (0u32, 4u32, 5u32)), -1);
        assert_eq!(rig.call("fir_new", (0u32, 0u32, 1u32)), -1);
        assert!(rig.call("fir_new", (0u32, 4u32, 4u32)) >= 0);
    }

    #[test]
    fn output_past_the_room_is_refused_and_not_cut() {
        let mut rig = Rig::new();
        let doubler = rig.call("resampler_new", 2.0);
        assert_eq!(rig.stream(doubler, 1_000, 1_999), -1);
        assert_eq!(rig.stream(doubler, 1_000, 2_000), 2_000);
        let filter = rig.call("fir_new", (0u32, 8u32, 3u32));
        assert_eq!(rig.stream(filter, 100, 33), -1);
        assert_eq!(rig.stream(filter, 100, 34), 34);
    }

    #[test]
    fn a_resampler_never_gives_more_than_its_bound() {
        let mut rig = Rig::new();
        for ratio in [0.024, 0.317, 1.0, 1.7, 48.0 / 44.1, 1_000.0] {
            let handle = rig.call("resampler_new", ratio);
            for len in [1u32, 7, 64, 333] {
                let most = (f64::from(len) * ratio).ceil() as u32 + 1;
                let written = rig.stream(handle, len, most);
                assert!(written >= 0, "ratio {ratio}, {len} samples");
            }
        }
    }

    #[test]
    fn one_call_takes_only_so_much_work() {
        let mut rig = Rig::new();
        let long = rig.call("fir_new", (0u32, MAX_TAPS as u32, 1u32));
        assert_eq!(rig.stream(long, 1 << 16, 1 << 16), -1);
        assert_eq!(rig.stream(long, 16, 16), 16);
        let short = rig.call("fir_new", (0u32, 1u32, 1u32));
        let over = MAX_CALL as u32 + 1;
        assert_eq!(rig.stream(short, over, over), -1);
    }

    #[test]
    fn kernels_share_one_memory_budget() {
        let mut rig = Rig::new();
        let len = 1u32 << 20;
        let room = KERNEL_LIMIT / fft_bytes(len as usize);
        for _ in 0..room {
            assert!(rig.call("fft_new", (len, 0u32)) >= 0);
        }
        assert_eq!(rig.call("fft_new", (len, 0u32)), -1);
        assert_eq!(rig.call("fft_run", (0i32, 0u32, len)), -1);
        rig.call("kernel_drop", 1i32);
        assert_eq!(rig.call("fft_run", (0i32, 0u32, len)), 0);
        assert_eq!(rig.call("fft_new", (len, 0u32)), -1);
    }
}
