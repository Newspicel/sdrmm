//! The C interface of Signal Hound's BB, SP, SM and VSG device APIs, declared from their public
//! API manuals. Every function returns a status: zero is success, negative an error, positive a
//! warning on a call that was carried out.

use std::ffi::{c_char, c_int, c_void};

pub type Status = c_int;

pub const AUTO: c_int = -1;
pub const DATA_32FC: c_int = 0;
pub const FALSE: c_int = 0;
pub const TRUE: c_int = 1;
pub const REFERENCE_INTERNAL: c_int = 0;
pub const REFERENCE_EXTERNAL: c_int = 1;

pub const BB_MAX_DEVICES: usize = 8;
pub const BB_TYPE_BB60A: c_int = 1;
pub const BB_TYPE_BB60C: c_int = 2;
pub const BB_TYPE_BB60D: c_int = 3;
pub const BB_STREAMING: u32 = 4;
pub const BB_STREAM_IQ: u32 = 0;
pub const BB_PORT_OFF: u32 = 0;
pub const BB60C_PORT1_REFERENCE_IN: u32 = 0x8;
pub const BB60D_PORT1_REFERENCE_IN: u32 = 1;
pub const BB_ADC_OVERFLOW: Status = 2;
pub const BB_CONNECTION_LOST: Status = -14;

pub const SP_MODE_IQ_STREAMING: c_int = 3;
pub const SP_ADC_OVERFLOW: Status = 3;

pub const SM_MODE_IQ_STREAMING: c_int = 3;
pub const SM_BASE_RATE_NATIVE: c_int = 0;
pub const SM_TYPE_SM200A: c_int = 0;
pub const SM_TYPE_SM200B: c_int = 1;
pub const SM_TYPE_SM200C: c_int = 2;
pub const SM_TYPE_SM435B: c_int = 3;
pub const SM_TYPE_SM435C: c_int = 4;
pub const SM_ADC_OVERFLOW: Status = 2;

pub type ErrorStringFn = unsafe extern "C" fn(Status) -> *const c_char;
pub type VersionFn = unsafe extern "C" fn() -> *const c_char;
pub type OpenBySerialFn = unsafe extern "C" fn(*mut c_int, c_int) -> Status;
pub type DeviceFn = unsafe extern "C" fn(c_int) -> Status;
pub type SetIntFn = unsafe extern "C" fn(c_int, c_int) -> Status;
pub type SetDoubleFn = unsafe extern "C" fn(c_int, f64) -> Status;
pub type IqParametersFn = unsafe extern "C" fn(c_int, *mut f64, *mut f64) -> Status;

pub type BbListFn = unsafe extern "C" fn(*mut c_int, *mut c_int, *mut c_int) -> Status;
pub type BbGainAttenFn = unsafe extern "C" fn(c_int, c_int, c_int) -> Status;
pub type BbConfigureIqFn = unsafe extern "C" fn(c_int, c_int, f64) -> Status;
pub type BbTwoWordsFn = unsafe extern "C" fn(c_int, u32, u32) -> Status;
pub type BbGetIqFn = unsafe extern "C" fn(
    c_int,
    *mut c_void,
    c_int,
    *mut c_int,
    c_int,
    c_int,
    *mut c_int,
    *mut c_int,
    *mut c_int,
    *mut c_int,
) -> Status;

pub type SpListFn = unsafe extern "C" fn(*mut c_int, *mut c_int) -> Status;
pub type SmListFn = unsafe extern "C" fn(*mut c_int, *mut c_int, *mut c_int) -> Status;
pub type SmBandwidthFn = unsafe extern "C" fn(c_int, c_int, f64) -> Status;
pub type GetIqFn = unsafe extern "C" fn(
    c_int,
    *mut c_void,
    c_int,
    *mut f64,
    c_int,
    *mut i64,
    c_int,
    *mut c_int,
    *mut c_int,
) -> Status;

pub const VSG_MAX_DEVICES: usize = 8;
pub const VSG_TYPE_60: c_int = 0;
pub const VSG_TYPE_200: c_int = 1;
pub const VSG_USB_TRANSFER_FAILED: Status = -5;

pub type GetDoubleFn = unsafe extern "C" fn(c_int, *mut f64) -> Status;
pub type VsgListFn = unsafe extern "C" fn(*mut c_int, *mut c_int, *mut c_int) -> Status;
pub type VsgSubmitFn = unsafe extern "C" fn(c_int, *mut f32, c_int) -> Status;

/// A function the library exports under `name`.
pub fn entry<T: Copy>(library: &libloading::Library, name: &str) -> Result<T, String> {
    let symbol: libloading::Symbol<'_, T> = unsafe { library.get(name.as_bytes()) }
        .map_err(|error| format!("{name} is missing: {error}"))?;
    Ok(*symbol)
}

/// A string the library owns, or nothing for a null pointer or an empty one.
#[must_use]
pub fn text(pointer: *const c_char) -> Option<String> {
    if pointer.is_null() {
        return None;
    }
    let text = unsafe { std::ffi::CStr::from_ptr(pointer) }.to_string_lossy();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// A setup step the analyser took, or the refusal that names it.
pub fn step(status: Status, what: &'static str) -> Result<(), crate::api::Refused> {
    if status < 0 {
        return Err(crate::api::Refused { status, what });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_null_or_empty_string_is_nothing() {
        assert_eq!(text(std::ptr::null()), None);
        assert_eq!(text(c"  ".as_ptr()), None);
        assert_eq!(text(c" 5.0.9 ".as_ptr()), Some("5.0.9".to_string()));
    }

    #[test]
    fn a_warning_is_a_step_taken() {
        assert!(step(BB_ADC_OVERFLOW, "reading").is_ok());
        assert_eq!(step(-3, "tuning").expect_err("refused").what, "tuning");
    }
}
