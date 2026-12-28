//! Worker threads started once and shared by every caller, so splitting a short task over
//! cores costs an atomic signal instead of a thread start or futex wakeup.

use std::{
    any::Any,
    cell::UnsafeCell,
    collections::VecDeque,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread::Thread,
    time::Duration,
};

/// How long a worker parks on an empty queue before it looks again without a wake.
pub const IDLE_PARK: Duration = Duration::from_millis(200);

/// Wakes a worker that parks while its queue is empty: a system call only while it sleeps, and
/// never a lost wake. Dropped, it wakes the worker once more, so a field declared after the
/// queue's end lets the worker find the queue abandoned at once.
pub struct Waker(Thread);

impl Waker {
    #[must_use]
    pub const fn new(worker: Thread) -> Self {
        Self(worker)
    }

    pub fn wake(&self) {
        self.0.unpark();
    }
}

impl Drop for Waker {
    fn drop(&mut self) {
        self.wake();
    }
}

type Task = dyn Fn(usize) + Sync;

const SPIN_LIMIT: usize = 1_500;
const SEAT_SHIFT: u32 = 16;
const EPOCH_SHIFT: u32 = 32;
const ACTIVE_MASK: u64 = 0xFFFF;
const SEAT_MASK: u64 = 0xFFFF << SEAT_SHIFT;

struct Slots<T>(Vec<UnsafeCell<Option<T>>>);

unsafe impl<T: Send> Sync for Slots<T> {}

impl<T> Slots<T> {
    fn new(count: usize) -> Self {
        Self((0..count).map(|_| UnsafeCell::new(None)).collect())
    }

    /// # Safety
    /// Each `index` may be written at most once across all threads before `into_vec`.
    unsafe fn write(&self, index: usize, value: T) {
        unsafe { *self.0[index].get() = Some(value) };
    }

    fn into_vec(self) -> Vec<T> {
        self.0
            .into_iter()
            .filter_map(UnsafeCell::into_inner)
            .collect()
    }
}

/// `task(i)` for every `i` below `count`, on up to `threads` threads counting the caller, the
/// results in index order. A panicking task panics here once every task has finished.
pub fn map<T: Send>(count: usize, threads: usize, task: impl Fn(usize) -> T + Sync) -> Vec<T> {
    if count == 0 {
        return Vec::new();
    }
    if threads <= 1 || count == 1 {
        return (0..count).map(task).collect();
    }
    let slots = Slots::new(count);
    run(count, threads, &|index| {
        let value = task(index);
        unsafe { slots.write(index, value) };
    });
    slots.into_vec()
}

/// `task(i)` for every `i` below `count`, on up to `threads` threads counting the caller.
pub fn run(count: usize, threads: usize, task: &(dyn Fn(usize) + Sync)) {
    if count == 0 {
        return;
    }
    let pool = pool();
    let helpers = threads.min(count).saturating_sub(1).min(pool.size);
    if helpers == 0 {
        (0..count).for_each(task);
        return;
    }
    if pool
        .fast
        .busy
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_ok()
    {
        run_fast(pool, count, helpers, task);
    } else {
        run_queued(pool, count, helpers, task);
    }
}

fn run_fast(pool: &'static Pool, count: usize, helpers: usize, task: &(dyn Fn(usize) + Sync)) {
    struct Release<'a>(&'a AtomicBool);
    impl Drop for Release<'_> {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }
    let guard = Release(&pool.fast.busy);
    let fast = &pool.fast;
    fast.prepare(task, count);
    let epoch = fast.epoch.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    let initial = (u64::from(epoch) << EPOCH_SHIFT) | ((helpers as u64) << SEAT_SHIFT);
    fast.state.store(initial, Ordering::SeqCst);
    if pool.sleeping.load(Ordering::SeqCst) > 0 {
        let _park = lock(&pool.queue);
        for _ in 0..helpers {
            pool.ready.notify_one();
        }
    }
    fast.work();
    fast.state.fetch_and(!SEAT_MASK, Ordering::SeqCst);
    let mut spins = 0;
    while (fast.state.load(Ordering::Acquire) & ACTIVE_MASK) != 0 {
        if spins < SPIN_LIMIT {
            spins += 1;
            std::hint::spin_loop();
        } else {
            let mut wait = lock(&fast.done_mu);
            fast.owner_waiting.store(true, Ordering::SeqCst);
            while (fast.state.load(Ordering::SeqCst) & ACTIVE_MASK) != 0 {
                wait = fast
                    .done_cv
                    .wait(wait)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            fast.owner_waiting.store(false, Ordering::Relaxed);
        }
    }
    let panic = lock(&fast.panic).take();
    drop(guard);
    if let Some(panic) = panic {
        resume_unwind(panic);
    }
}

fn run_queued(pool: &'static Pool, count: usize, helpers: usize, task: &(dyn Fn(usize) + Sync)) {
    let job = Arc::new(Job::new(task, count));
    {
        let mut queue = lock(&pool.queue);
        queue.extend(std::iter::repeat_n(Arc::clone(&job), helpers));
        pool.queued.fetch_add(helpers, Ordering::Release);
    }
    if pool.sleeping.load(Ordering::SeqCst) > 0 {
        let _park = lock(&pool.queue);
        for _ in 0..helpers {
            pool.ready.notify_one();
        }
    }
    job.work();
    job.wait();
    let panic = lock(&job.panic).take();
    if let Some(panic) = panic {
        resume_unwind(panic);
    }
}

/// Static uncontended slot so consecutive parallel calls avoid allocation and condvar wakeups.
struct FastJob {
    busy: AtomicBool,
    epoch: std::sync::atomic::AtomicU32,
    state: AtomicU64,
    task: UnsafeCell<Option<*const Task>>,
    count: AtomicUsize,
    next: AtomicUsize,
    panic: Mutex<Option<Box<dyn Any + Send>>>,
    owner_waiting: AtomicBool,
    done_mu: Mutex<()>,
    done_cv: Condvar,
}

unsafe impl Sync for FastJob {}

impl FastJob {
    fn new() -> Self {
        Self {
            busy: AtomicBool::new(false),
            epoch: std::sync::atomic::AtomicU32::new(0),
            state: AtomicU64::new(0),
            task: UnsafeCell::new(None),
            count: AtomicUsize::new(0),
            next: AtomicUsize::new(0),
            panic: Mutex::new(None),
            owner_waiting: AtomicBool::new(false),
            done_mu: Mutex::new(()),
            done_cv: Condvar::new(),
        }
    }

    #[expect(
        clippy::transmute_ptr_to_ptr,
        reason = "only a transmute can widen the borrow's lifetime, which run_fast guards"
    )]
    fn prepare(&self, task: &(dyn Fn(usize) + Sync), count: usize) {
        let ptr: *const (dyn Fn(usize) + Sync + '_) = task;
        let static_ptr =
            unsafe { std::mem::transmute::<*const (dyn Fn(usize) + Sync + '_), *const Task>(ptr) };
        unsafe { *self.task.get() = Some(static_ptr) };
        self.count.store(count, Ordering::Relaxed);
        self.next.store(0, Ordering::Relaxed);
        *lock(&self.panic) = None;
    }

    fn work(&self) {
        let count = self.count.load(Ordering::Relaxed);
        let Some(ptr) = (unsafe { *self.task.get() }) else {
            return;
        };
        let task = unsafe { &*ptr };
        loop {
            let index = self.next.fetch_add(1, Ordering::Relaxed);
            if index >= count {
                return;
            }
            if let Err(panic) = catch_unwind(AssertUnwindSafe(|| task(index))) {
                lock(&self.panic).get_or_insert(panic);
            }
        }
    }

    fn try_join(&self, last_epoch: &mut u32) -> bool {
        let mut s = self.state.load(Ordering::Acquire);
        loop {
            let epoch = (s >> EPOCH_SHIFT) as u32;
            let seats = (s & SEAT_MASK) >> SEAT_SHIFT;
            if epoch == *last_epoch || seats == 0 {
                return false;
            }
            let next = (s - (1 << SEAT_SHIFT)) + 1;
            match self
                .state
                .compare_exchange_weak(s, next, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => {
                    *last_epoch = epoch;
                    return true;
                }
                Err(actual) => s = actual,
            }
        }
    }

    fn leave(&self) {
        let prev = self.state.fetch_sub(1, Ordering::SeqCst);
        if (prev & ACTIVE_MASK) == 1 && self.owner_waiting.load(Ordering::SeqCst) {
            let _wait = lock(&self.done_mu);
            self.done_cv.notify_one();
        }
    }
}

/// Fallback queued job for concurrent or nested calls.
struct Job {
    task: *const Task,
    count: usize,
    next: AtomicUsize,
    finished: AtomicUsize,
    panic: Mutex<Option<Box<dyn Any + Send>>>,
    done: Mutex<bool>,
    wake: Condvar,
}

unsafe impl Send for Job {}
unsafe impl Sync for Job {}

impl Job {
    #[expect(
        clippy::transmute_ptr_to_ptr,
        reason = "only a transmute can widen the borrow's lifetime, which the type explains"
    )]
    fn new(task: &(dyn Fn(usize) + Sync), count: usize) -> Self {
        let task: *const (dyn Fn(usize) + Sync + '_) = task;
        Self {
            task: unsafe {
                std::mem::transmute::<*const (dyn Fn(usize) + Sync + '_), *const Task>(task)
            },
            count,
            next: AtomicUsize::new(0),
            finished: AtomicUsize::new(0),
            panic: Mutex::new(None),
            done: Mutex::new(false),
            wake: Condvar::new(),
        }
    }

    fn work(&self) {
        loop {
            let index = self.next.fetch_add(1, Ordering::Relaxed);
            if index >= self.count {
                return;
            }
            let task = unsafe { &*self.task };
            if let Err(panic) = catch_unwind(AssertUnwindSafe(|| task(index))) {
                lock(&self.panic).get_or_insert(panic);
            }
            if self.finished.fetch_add(1, Ordering::AcqRel) + 1 == self.count {
                *lock(&self.done) = true;
                self.wake.notify_all();
            }
        }
    }

    fn wait(&self) {
        let mut done = lock(&self.done);
        while !*done {
            done = self.wake.wait(done).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

struct Pool {
    fast: FastJob,
    queue: Mutex<VecDeque<Arc<Job>>>,
    queued: AtomicUsize,
    sleeping: AtomicUsize,
    ready: Condvar,
    size: usize,
}

fn pool() -> &'static Pool {
    static POOL: OnceLock<&'static Pool> = OnceLock::new();
    POOL.get_or_init(|| {
        let wanted = std::thread::available_parallelism().map_or(1, |n| n.get().saturating_sub(1));
        let pool: &'static Pool = Box::leak(Box::new(Pool {
            fast: FastJob::new(),
            queue: Mutex::new(VecDeque::new()),
            queued: AtomicUsize::new(0),
            sleeping: AtomicUsize::new(0),
            ready: Condvar::new(),
            size: wanted,
        }));
        let started = (0..wanted)
            .take_while(|index| {
                std::thread::Builder::new()
                    .name(format!("dsp worker {index}"))
                    .spawn(move || serve(pool))
                    .is_ok()
            })
            .count();
        if started == wanted {
            pool
        } else {
            Box::leak(Box::new(Pool {
                fast: FastJob::new(),
                queue: Mutex::new(VecDeque::new()),
                queued: AtomicUsize::new(0),
                sleeping: AtomicUsize::new(0),
                ready: Condvar::new(),
                size: 0,
            }))
        }
    })
}

fn serve(pool: &'static Pool) {
    let mut last_epoch = 0u32;
    let mut spins = 0usize;
    loop {
        if pool.fast.try_join(&mut last_epoch) {
            pool.fast.work();
            pool.fast.leave();
            spins = 0;
            continue;
        }
        if pool.queued.load(Ordering::Acquire) > 0 {
            let job = {
                let mut queue = lock(&pool.queue);
                let job = queue.pop_front();
                if job.is_some() {
                    pool.queued.fetch_sub(1, Ordering::Relaxed);
                }
                job
            };
            if let Some(job) = job {
                job.work();
                spins = 0;
                continue;
            }
        }
        if spins < SPIN_LIMIT {
            spins += 1;
            std::hint::spin_loop();
            continue;
        }
        let mut queue = lock(&pool.queue);
        pool.sleeping.fetch_add(1, Ordering::SeqCst);
        loop {
            if let Some(job) = queue.pop_front() {
                pool.queued.fetch_sub(1, Ordering::Relaxed);
                pool.sleeping.fetch_sub(1, Ordering::Relaxed);
                drop(queue);
                job.work();
                spins = 0;
                break;
            }
            if pool.fast.try_join(&mut last_epoch) {
                pool.sleeping.fetch_sub(1, Ordering::Relaxed);
                drop(queue);
                pool.fast.work();
                pool.fast.leave();
                spins = 0;
                break;
            }
            queue = pool
                .ready
                .wait(queue)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_index_runs_once_in_order() {
        for threads in [1, 2, 8, 64] {
            let out = map(1000, threads, |index| index * 3);
            assert_eq!(out, (0..1000).map(|index| index * 3).collect::<Vec<_>>());
        }
    }

    #[test]
    fn tasks_borrow_the_callers_data() {
        let data: Vec<u64> = (0..4096).collect();
        let sums = map(16, 8, |part| data[part * 256..][..256].iter().sum::<u64>());
        assert_eq!(sums.iter().sum::<u64>(), data.iter().sum::<u64>());
    }

    #[test]
    fn a_dropped_waker_ends_the_park_of_its_worker() {
        let worker = std::thread::spawn(|| std::thread::park_timeout(Duration::from_secs(30)));
        let started = std::time::Instant::now();
        drop(Waker::new(worker.thread().clone()));
        worker.join().expect("worker");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn nested_calls_finish() {
        let out = map(8, 8, |outer| {
            map(8, 8, |inner| outer * inner).iter().sum::<usize>()
        });
        assert_eq!(out, (0..8).map(|outer| outer * 28).collect::<Vec<_>>());
    }

    #[test]
    fn a_panicking_task_panics_the_caller_after_the_rest() {
        let ran = AtomicUsize::new(0);
        let caught = catch_unwind(AssertUnwindSafe(|| {
            run(64, 8, &|index| {
                ran.fetch_add(1, Ordering::Relaxed);
                assert_ne!(index, 7);
            });
        }));
        assert!(caught.is_err());
        assert_eq!(ran.load(Ordering::Relaxed), 64);
        assert_eq!(map(4, 8, |index| index), vec![0, 1, 2, 3]);
    }
}
