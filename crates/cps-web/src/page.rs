use std::time::Duration;

use sdrmm_cps::{CpsError, Progress, SerialLink, TransferControl, programmer::Host};
use sdrmm_wire::cps::{ConversionReport, RadioIdent};
use serde::Serialize;

use crate::{answer, call::Failure};

mod imports {
    #[link(wasm_import_module = "page")]
    unsafe extern "C" {
        pub fn open(baud: u32) -> i32;
        pub fn close();
        pub fn send(data: *const u8, len: usize) -> i32;
        pub fn receive(buffer: *mut u8, len: usize, timeout_ms: u32) -> i32;
        pub fn discard();
        pub fn lines(asserted: u32) -> i32;
        pub fn trouble(buffer: *mut u8, len: usize) -> usize;
        pub fn pause(ms: u32);
        pub fn cancelled() -> u32;
        pub fn overwriting() -> i32;
        pub fn tell(json: *const u8, len: usize);
        pub fn reply(outcome: u32, json: *const u8, len: usize, image: *const u8, image_len: usize);
    }
}

const TROUBLE_BYTES: usize = 512;

fn done(code: i32) -> Result<(), CpsError> {
    if code >= 0 {
        return Ok(());
    }
    let mut buffer = [0u8; TROUBLE_BYTES];
    let len = unsafe { imports::trouble(buffer.as_mut_ptr(), buffer.len()) };
    let text = String::from_utf8_lossy(&buffer[..len.min(TROUBLE_BYTES)]);
    Err(CpsError::Transport(text.into_owned()))
}

fn millis(time: Duration) -> u32 {
    u32::try_from(time.as_millis()).unwrap_or(u32::MAX)
}

/// What the page shows of a running transfer.
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum News<'a> {
    Progress {
        step: &'a str,
        done: u64,
        total: u64,
    },
    Waiting,
    Met {
        ident: &'a RadioIdent,
    },
    Fitted {
        report: &'a ConversionReport,
    },
}

fn tell(news: &News<'_>) {
    if let Ok(json) = serde_json::to_vec(news) {
        unsafe { imports::tell(json.as_ptr(), json.len()) };
    }
}

struct Link;

impl SerialLink for Link {
    fn send(&mut self, data: &[u8]) -> Result<(), CpsError> {
        done(unsafe { imports::send(data.as_ptr(), data.len()) })
    }

    fn receive(&mut self, buffer: &mut [u8], timeout: Duration) -> Result<(), CpsError> {
        let got = unsafe { imports::receive(buffer.as_mut_ptr(), buffer.len(), millis(timeout)) };
        done(got)?;
        let got = got as usize;
        if got == buffer.len() {
            return Ok(());
        }
        Err(CpsError::Timeout {
            wanted: buffer.len(),
            got,
        })
    }

    fn discard_input(&mut self) -> Result<(), CpsError> {
        unsafe { imports::discard() };
        Ok(())
    }

    fn set_control_lines(&mut self, asserted: bool) -> Result<(), CpsError> {
        done(unsafe { imports::lines(u32::from(asserted)) })
    }

    /// Web Serial sets the rate only when it opens a port.
    fn set_baud(&mut self, baud: u32) -> Result<(), CpsError> {
        done(unsafe { imports::open(baud) })
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        unsafe { imports::close() };
    }
}

struct Page;

impl TransferControl for Page {
    fn cancelled(&self) -> bool {
        unsafe { imports::cancelled() != 0 }
    }

    fn report(&self, progress: Progress) {
        tell(&News::Progress {
            step: &progress.step,
            done: progress.done,
            total: progress.total,
        });
    }
}

impl Host for Page {
    type Error = CpsError;

    fn open(&self, baud: u32) -> Result<Box<dyn SerialLink>, CpsError> {
        done(unsafe { imports::open(baud) })?;
        Ok(Box::new(Link))
    }

    fn pause(&self, time: Duration) {
        unsafe { imports::pause(millis(time)) };
    }

    fn waiting(&self) {
        tell(&News::Waiting);
    }

    fn met(&self, ident: &RadioIdent) {
        tell(&News::Met { ident });
    }

    fn fitted(&self, report: ConversionReport) {
        tell(&News::Fitted { report: &report });
    }

    fn overwriting(&self) -> Result<(), CpsError> {
        done(unsafe { imports::overwriting() })
    }
}

#[derive(Clone, Copy)]
enum Outcome {
    Failed = 0,
    Done = 1,
    Cancelled = 2,
}

fn reply(outcome: Outcome, json: &[u8], image: &[u8]) {
    unsafe {
        imports::reply(
            outcome as u32,
            json.as_ptr(),
            json.len(),
            image.as_ptr(),
            image.len(),
        );
    }
}

/// Room for `len` bytes, which [`call`] takes back.
#[unsafe(no_mangle)]
pub extern "C" fn alloc(len: usize) -> *mut u8 {
    Box::into_raw(vec![0u8; len].into_boxed_slice()).cast()
}

/// # Safety
/// Both buffers come from [`alloc`] with these lengths and are not used again. An empty image
/// means none.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn call(json: *mut u8, len: usize, image: *mut u8, image_len: usize) {
    std::panic::set_hook(Box::new(|info| {
        reply(
            Outcome::Failed,
            format!("the programmer failed: {info}").as_bytes(),
            &[],
        );
    }));
    let take = |data: *mut u8, len: usize| unsafe {
        Box::from_raw(std::ptr::slice_from_raw_parts_mut(data, len))
    };
    let (json, image) = (take(json, len), take(image, image_len));
    let image = (!image.is_empty()).then_some(&*image);
    match run(&json, image) {
        Ok((body, image)) => reply(Outcome::Done, &body, &image),
        Err(failure) => {
            let outcome = if failure.cancelled {
                Outcome::Cancelled
            } else {
                Outcome::Failed
            };
            reply(outcome, failure.text.as_bytes(), &[]);
        }
    }
}

fn run(json: &[u8], image: Option<&[u8]>) -> Result<(Vec<u8>, Vec<u8>), Failure> {
    let answer = answer(serde_json::from_slice(json)?, image, &Page)?;
    Ok((serde_json::to_vec(&answer.body)?, answer.image))
}
