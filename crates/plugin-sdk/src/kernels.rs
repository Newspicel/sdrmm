//! The heavy `dsp` kernels, run natively by the host when the plugin runs as WASM.
//!
//! Built for any other target, for the plugin's own tests, they run `sdrmm_dsp` in-process, so a
//! plugin behaves the same under `cargo test` as inside the server.

use num_complex::Complex;
use sdrmm_wire::plugin::import::RESAMPLER_RATIOS;

/// Host imports. Every call is sound: only plain values and buffers that live in this module's
/// memory for the whole call cross the boundary.
#[cfg(target_arch = "wasm32")]
mod host {
    #[link(wasm_import_module = "sdrmm")]
    unsafe extern "C" {
        pub fn fir_new(taps_ptr: u32, taps_len: u32, decimation: u32) -> i32;
        pub fn fir_process(
            handle: i32,
            in_ptr: u32,
            in_len: u32,
            out_ptr: u32,
            out_cap: u32,
        ) -> i32;
        pub fn fft_new(len: u32, inverse: u32) -> i32;
        pub fn fft_run(handle: i32, buf_ptr: u32, len: u32) -> i32;
        pub fn resampler_new(ratio: f64) -> i32;
        pub fn resampler_process(
            handle: i32,
            in_ptr: u32,
            in_len: u32,
            out_ptr: u32,
            out_cap: u32,
        ) -> i32;
        pub fn kernel_drop(handle: i32);
        pub fn log(level: u32, ptr: u32, len: u32);
    }

    pub fn address<T>(slice: &[T]) -> u32 {
        slice.as_ptr() as usize as u32
    }

    pub fn len(len: usize) -> u32 {
        u32::try_from(len).unwrap_or(u32::MAX)
    }

    /// How many samples a kernel wrote, logging a call the host refused.
    pub fn written(count: i32, what: &str) -> usize {
        usize::try_from(count).unwrap_or_else(|_| {
            super::log(&format!("host refused a {what} call"));
            0
        })
    }

    pub fn checked(handle: i32, what: &str) -> Result<i32, String> {
        if handle < 0 {
            Err(format!("host refused the {what} kernel"))
        } else {
            Ok(handle)
        }
    }
}

/// A complex FIR filter with decimation.
pub struct Fir {
    #[cfg(target_arch = "wasm32")]
    handle: i32,
    #[cfg(target_arch = "wasm32")]
    decimation: usize,
    #[cfg(not(target_arch = "wasm32"))]
    inner: sdrmm_dsp::Decimator,
}

impl Fir {
    pub fn new(taps: &[f32], decimation: usize) -> Result<Self, String> {
        if decimation == 0 || decimation > taps.len() {
            return Err(format!(
                "a FIR of {} taps cannot decimate by {decimation}",
                taps.len()
            ));
        }
        #[cfg(target_arch = "wasm32")]
        {
            let handle = unsafe {
                host::fir_new(
                    host::address(taps),
                    host::len(taps.len()),
                    host::len(decimation),
                )
            };
            Ok(Self {
                handle: host::checked(handle, "FIR")?,
                decimation,
            })
        }
        #[cfg(not(target_arch = "wasm32"))]
        Ok(Self {
            inner: sdrmm_dsp::Decimator::new(taps, decimation),
        })
    }

    /// Filters `input` into `out`, replacing what `out` held.
    pub fn process(&mut self, input: &[Complex<f32>], out: &mut Vec<Complex<f32>>) {
        #[cfg(target_arch = "wasm32")]
        {
            out.resize(input.len() / self.decimation + 1, Complex::new(0.0, 0.0));
            let written = unsafe {
                host::fir_process(
                    self.handle,
                    host::address(input),
                    host::len(input.len()),
                    host::address(out),
                    host::len(out.len()),
                )
            };
            out.truncate(host::written(written, "FIR"));
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.inner.process(input, out);
    }
}

/// An in-place FFT of one fixed length.
pub struct Fft {
    len: usize,
    #[cfg(target_arch = "wasm32")]
    handle: i32,
    #[cfg(not(target_arch = "wasm32"))]
    inner: sdrmm_dsp::math::fft::Transform,
}

impl Fft {
    pub fn forward(len: usize) -> Result<Self, String> {
        Self::new(len, false)
    }

    pub fn inverse(len: usize) -> Result<Self, String> {
        Self::new(len, true)
    }

    fn new(len: usize, inverse: bool) -> Result<Self, String> {
        if len == 0 {
            return Err("an FFT needs a length".to_owned());
        }
        #[cfg(target_arch = "wasm32")]
        {
            let handle = unsafe { host::fft_new(host::len(len), u32::from(inverse)) };
            Ok(Self {
                len,
                handle: host::checked(handle, "FFT")?,
            })
        }
        #[cfg(not(target_arch = "wasm32"))]
        Ok(Self {
            len,
            inner: if inverse {
                sdrmm_dsp::math::fft::Transform::inverse(len)
            } else {
                sdrmm_dsp::math::fft::Transform::forward(len)
            },
        })
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.len
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Transforms the first `len` samples of `buf` in place; a shorter buffer is left alone.
    pub fn run(&mut self, buf: &mut [Complex<f32>]) {
        if buf.len() < self.len {
            return;
        }
        let buf = &mut buf[..self.len];
        #[cfg(target_arch = "wasm32")]
        {
            let ran =
                unsafe { host::fft_run(self.handle, host::address(buf), host::len(buf.len())) };
            host::written(ran, "FFT");
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.inner.process(buf);
    }
}

/// A fractional resampler by a fixed ratio of output to input rate.
pub struct Resampler {
    #[cfg(target_arch = "wasm32")]
    handle: i32,
    #[cfg(target_arch = "wasm32")]
    ratio: f64,
    #[cfg(not(target_arch = "wasm32"))]
    inner: sdrmm_dsp::FracResampler,
}

impl Resampler {
    pub fn new(ratio: f64) -> Result<Self, String> {
        if !RESAMPLER_RATIOS.contains(&ratio) {
            return Err(format!(
                "a resampling ratio must lie from {} to {}, got {ratio}",
                RESAMPLER_RATIOS.start(),
                RESAMPLER_RATIOS.end()
            ));
        }
        #[cfg(target_arch = "wasm32")]
        {
            let handle = unsafe { host::resampler_new(ratio) };
            Ok(Self {
                handle: host::checked(handle, "resampler")?,
                ratio,
            })
        }
        #[cfg(not(target_arch = "wasm32"))]
        Ok(Self {
            inner: sdrmm_dsp::FracResampler::new(ratio),
        })
    }

    pub fn process(&mut self, input: &[Complex<f32>], out: &mut Vec<Complex<f32>>) {
        #[cfg(target_arch = "wasm32")]
        {
            let cap = (input.len() as f64 * self.ratio).ceil() as usize + 16;
            out.resize(cap, Complex::new(0.0, 0.0));
            let written = unsafe {
                host::resampler_process(
                    self.handle,
                    host::address(input),
                    host::len(input.len()),
                    host::address(out),
                    host::len(out.len()),
                )
            };
            out.truncate(host::written(written, "resampler"));
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.inner.process(input, out);
    }
}

#[cfg(target_arch = "wasm32")]
impl Drop for Fir {
    fn drop(&mut self) {
        unsafe { host::kernel_drop(self.handle) }
    }
}

#[cfg(target_arch = "wasm32")]
impl Drop for Fft {
    fn drop(&mut self) {
        unsafe { host::kernel_drop(self.handle) }
    }
}

#[cfg(target_arch = "wasm32")]
impl Drop for Resampler {
    fn drop(&mut self) {
        unsafe { host::kernel_drop(self.handle) }
    }
}

/// Writes a line to the server log.
pub fn log(message: &str) {
    #[cfg(target_arch = "wasm32")]
    unsafe {
        host::log(
            0,
            host::address(message.as_bytes()),
            host::len(message.len()),
        );
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let _ = message;
    }
}
