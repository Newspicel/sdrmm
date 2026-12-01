//! Threads a decoder runs beside the DSP thread. A panic in one is kept where whoever shows
//! thread faults reads it, and the thread serves on.

use std::{
    any::Any,
    collections::BTreeMap,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Mutex, PoisonError},
    thread,
};

use sdrmm_wire::ThreadFault;

/// How often each helper thread panicked and what it said last, by its name. The threads start
/// deep in a decoder, far from anything that shows faults, so the process keeps them.
static FAULTS: Mutex<BTreeMap<String, (u64, String)>> = Mutex::new(BTreeMap::new());

/// Runs one unit of a helper thread's work. A panic in it is kept for [`faults`] under the
/// thread's name and `None` comes back, so the thread serves on.
pub fn unit<T>(work: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(work))
        .map_err(|payload| {
            let current = thread::current();
            let name = current.name().unwrap_or("decoder-helper");
            let error = format!("{name} panicked: {}", said(&*payload));
            let mut faults = FAULTS.lock().unwrap_or_else(PoisonError::into_inner);
            let (panics, last) = faults.entry(name.to_owned()).or_default();
            *panics += 1;
            *last = error;
        })
        .ok()
}

/// Every helper thread that has panicked.
pub fn faults() -> Vec<ThreadFault> {
    FAULTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .map(|(thread, (panics, error))| ThreadFault {
            thread: thread.clone(),
            node: None,
            panics: *panics,
            error: error.clone(),
        })
        .collect()
}

fn said(payload: &(dyn Any + Send)) -> &str {
    if let Some(text) = payload.downcast_ref::<&'static str>() {
        text
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.as_str()
    } else {
        "no message"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filed(thread: &str) -> Option<ThreadFault> {
        faults().into_iter().find(|fault| fault.thread == thread)
    }

    #[test]
    fn a_unit_that_panics_is_kept_under_its_thread_and_the_next_still_runs() {
        let served = thread::Builder::new()
            .name("helper-under-test".to_owned())
            .spawn(|| {
                [1, 2, 3].map(|item| {
                    unit(|| {
                        assert!(item != 2, "item {item} is bad");
                        item
                    })
                })
            })
            .expect("a thread")
            .join()
            .expect("the thread lived");
        assert_eq!(served, [Some(1), None, Some(3)]);
        let fault = filed("helper-under-test").expect("filed");
        assert_eq!(fault.panics, 1);
        assert_eq!(fault.error, "helper-under-test panicked: item 2 is bad");
    }
}
