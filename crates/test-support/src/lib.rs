#[cfg(feature = "denoise-models")]
mod denoise_models;

#[cfg(feature = "denoise-models")]
pub use denoise_models::denoise_model;

pub mod reference_data;
#[cfg(feature = "xng")]
pub mod xng;

use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    time::{Duration, Instant},
};

thread_local! {
    static THREAD_ALLOCS: Cell<u64> = const { Cell::new(0) };
    static THREAD_HELD: Cell<i64> = const { Cell::new(0) };
}

fn count_one() {
    let _ = THREAD_ALLOCS.try_with(|count| count.set(count.get() + 1));
}

fn thread_allocs() -> u64 {
    THREAD_ALLOCS.try_with(Cell::get).unwrap_or(0)
}

fn hold(bytes: usize) {
    let _ = THREAD_HELD.try_with(|held| held.set(held.get() + bytes as i64));
}

fn release(bytes: usize) {
    let _ = THREAD_HELD.try_with(|held| held.set(held.get() - bytes as i64));
}

fn thread_held() -> i64 {
    THREAD_HELD.try_with(Cell::get).unwrap_or(0)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CountingAlloc;

impl CountingAlloc {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count_one();
        hold(layout.size());
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count_one();
        hold(layout.size());
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count_one();
        release(layout.size());
        hold(new_size);
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        release(layout.size());
        unsafe { System.dealloc(ptr, layout) }
    }
}

fn assert_counting() {
    let canary = thread_allocs();
    std::hint::black_box(Box::new(0u8));
    assert!(
        thread_allocs() > canary,
        "CountingAlloc is not this binary's #[global_allocator]; a zero-alloc assertion \
         would pass vacuously"
    );
}

#[must_use]
pub fn measure_allocs(f: impl FnOnce()) -> u64 {
    assert_counting();
    let before = thread_allocs();
    f();
    thread_allocs() - before
}

/// The bytes this thread holds once `f` ran, less what it held before: what `f` allocated and
/// kept. Memory another thread allocated and `f` freed counts against it.
#[must_use]
pub fn measure_growth(f: impl FnOnce()) -> i64 {
    assert_counting();
    let before = thread_held();
    f();
    thread_held() - before
}

pub fn assert_no_alloc(label: &str, f: impl FnOnce()) {
    let allocs = measure_allocs(f);
    assert_eq!(
        allocs, 0,
        "{label}: {allocs} allocation(s) on the steady-state path"
    );
}

pub const TIMED_BATCHES: usize = 5;

#[must_use]
pub fn measure_throughput(iters: u64, samples_per_iter: u64, f: impl FnMut()) -> f64 {
    measure_throughput_over(iters, samples_per_iter, Duration::ZERO, f)
}

/// Like [`measure_throughput`], timing batches until `span` passed, at least [`TIMED_BATCHES`]
/// of them. Five short batches fit inside one burst of a neighbour on a shared runner; batches
/// spread over a longer span let the best one miss it.
#[must_use]
pub fn measure_throughput_over(
    iters: u64,
    samples_per_iter: u64,
    span: Duration,
    mut f: impl FnMut(),
) -> f64 {
    for _ in 0..iters {
        f();
    }
    let samples = (iters as f64) * (samples_per_iter as f64);
    let mut best = 0.0f64;
    let began = Instant::now();
    let mut batches = 0;
    while batches < TIMED_BATCHES || began.elapsed() < span {
        let start = Instant::now();
        for _ in 0..iters {
            f();
        }
        let elapsed = start.elapsed().as_secs_f64().max(1e-9);
        best = best.max(samples / elapsed / 1e6);
        batches += 1;
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn batches_run_on_until_the_span_passed() {
        let mut calls = 0;
        let span = Duration::from_millis(20);
        let began = Instant::now();
        let rate = measure_throughput_over(2, 1, span, || {
            calls += 1;
            std::thread::sleep(Duration::from_millis(1));
        });
        assert!(began.elapsed() >= span);
        assert!(calls > 2 * (TIMED_BATCHES + 1), "{calls}");
        assert!(rate > 0.0);

        let mut calls = 0;
        let _ = measure_throughput(3, 1, || calls += 1);
        assert_eq!(calls, 3 * (TIMED_BATCHES + 1));
    }
}
