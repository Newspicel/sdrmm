use std::ffi::c_int;

use crate::{
    api::{Adapter, Fetched, Refused},
    caps::bandwidth_for,
    ffi::{self, step},
    model::{Family, Found, Reference, Setup},
};

/// The BB API: BB60A, BB60C and BB60D.
pub struct BbAdapter {
    error_string: ffi::ErrorStringFn,
    version: ffi::VersionFn,
    list: ffi::BbListFn,
    open: ffi::OpenBySerialFn,
    close: ffi::DeviceFn,
    abort: ffi::DeviceFn,
    gain_atten: ffi::BbGainAttenFn,
    level: ffi::SetDoubleFn,
    center: ffi::SetDoubleFn,
    configure_iq: ffi::BbConfigureIqFn,
    data_type: ffi::SetIntFn,
    configure_io: ffi::BbTwoWordsFn,
    initiate: ffi::BbTwoWordsFn,
    parameters: ffi::IqParametersFn,
    get_iq: ffi::BbGetIqFn,
    _library: libloading::Library,
}

fn model(kind: c_int) -> &'static str {
    match kind {
        ffi::BB_TYPE_BB60A => "BB60A",
        ffi::BB_TYPE_BB60C => "BB60C",
        ffi::BB_TYPE_BB60D => "BB60D",
        _ => "BB60",
    }
}

/// What port 1 is set to. Only the BB60C and BB60D take a 10 MHz reference there.
fn port_word(model: &str, reference: Reference) -> Option<u32> {
    let reference_in = match model {
        "BB60C" => ffi::BB60C_PORT1_REFERENCE_IN,
        "BB60D" => ffi::BB60D_PORT1_REFERENCE_IN,
        _ => return None,
    };
    Some(match reference {
        Reference::External => reference_in,
        Reference::Internal => ffi::BB_PORT_OFF,
    })
}

impl BbAdapter {
    pub fn bind(library: libloading::Library) -> Result<Self, String> {
        Ok(Self {
            error_string: ffi::entry(&library, "bbGetErrorString")?,
            version: ffi::entry(&library, "bbGetAPIVersion")?,
            list: ffi::entry(&library, "bbGetSerialNumberList2")?,
            open: ffi::entry(&library, "bbOpenDeviceBySerialNumber")?,
            close: ffi::entry(&library, "bbCloseDevice")?,
            abort: ffi::entry(&library, "bbAbort")?,
            gain_atten: ffi::entry(&library, "bbConfigureGainAtten")?,
            level: ffi::entry(&library, "bbConfigureRefLevel")?,
            center: ffi::entry(&library, "bbConfigureIQCenter")?,
            configure_iq: ffi::entry(&library, "bbConfigureIQ")?,
            data_type: ffi::entry(&library, "bbConfigureIQDataType")?,
            configure_io: ffi::entry(&library, "bbConfigureIO")?,
            initiate: ffi::entry(&library, "bbInitiate")?,
            parameters: ffi::entry(&library, "bbQueryIQParameters")?,
            get_iq: ffi::entry(&library, "bbGetIQUnpacked")?,
            _library: library,
        })
    }
}

impl Adapter for BbAdapter {
    fn family(&self) -> Family {
        Family::Bb
    }

    fn version(&self) -> String {
        ffi::text(unsafe { (self.version)() }).unwrap_or_default()
    }

    fn error_text(&self, status: ffi::Status) -> Option<String> {
        ffi::text(unsafe { (self.error_string)(status) })
    }

    fn list(&self) -> Result<Vec<Found>, ffi::Status> {
        let mut serials: [c_int; ffi::BB_MAX_DEVICES] = [0; ffi::BB_MAX_DEVICES];
        let mut kinds: [c_int; ffi::BB_MAX_DEVICES] = [0; ffi::BB_MAX_DEVICES];
        let mut count: c_int = 0;
        let status =
            unsafe { (self.list)(serials.as_mut_ptr(), kinds.as_mut_ptr(), &raw mut count) };
        if status < 0 {
            return Err(status);
        }
        let count = usize::try_from(count).unwrap_or(0).min(ffi::BB_MAX_DEVICES);
        Ok((0..count)
            .map(|index| Found {
                family: Family::Bb,
                serial: serials[index],
                model: model(kinds[index]).to_string(),
            })
            .collect())
    }

    fn open(&self, serial: i32) -> Result<i32, ffi::Status> {
        let mut handle: c_int = -1;
        let status = unsafe { (self.open)(&raw mut handle, serial) };
        if status < 0 {
            return Err(status);
        }
        Ok(handle)
    }

    fn close(&self, handle: i32) -> ffi::Status {
        unsafe { (self.close)(handle) }
    }

    fn abort(&self, handle: i32) -> ffi::Status {
        unsafe { (self.abort)(handle) }
    }

    fn set_up(&self, handle: i32, model: &str, setup: &Setup, port: bool) -> Result<(), Refused> {
        let decimation = 1 << setup.halvings;
        let bandwidth = bandwidth_for(Family::Bb, setup.halvings);
        unsafe {
            step(
                (self.gain_atten)(handle, ffi::AUTO, ffi::AUTO),
                "leaving gain and attenuation to the analyser",
            )?;
            step(
                (self.level)(handle, setup.level_dbm),
                "setting the reference level",
            )?;
            step(
                (self.center)(handle, setup.center_hz),
                "setting the centre frequency",
            )?;
            step(
                (self.configure_iq)(handle, decimation, bandwidth),
                "setting the IQ rate",
            )?;
            step(
                (self.data_type)(handle, ffi::DATA_32FC),
                "setting the sample type",
            )?;
            if port && let Some(word) = port_word(model, setup.reference) {
                step(
                    (self.configure_io)(handle, word, ffi::BB_PORT_OFF),
                    "switching the frequency reference",
                )?;
            }
        }
        Ok(())
    }

    fn initiate(&self, handle: i32) -> ffi::Status {
        unsafe { (self.initiate)(handle, ffi::BB_STREAMING, ffi::BB_STREAM_IQ) }
    }

    fn rate(&self, handle: i32) -> Result<f64, ffi::Status> {
        let mut rate = 0.0;
        let mut bandwidth = 0.0;
        let status = unsafe { (self.parameters)(handle, &raw mut rate, &raw mut bandwidth) };
        if status < 0 {
            return Err(status);
        }
        Ok(rate)
    }

    fn fetch(&self, handle: i32, out: &mut [f32]) -> Fetched {
        let pairs = c_int::try_from(out.len() / 2).unwrap_or(c_int::MAX);
        let mut remaining: c_int = 0;
        let mut lost: c_int = 0;
        let mut seconds: c_int = 0;
        let mut nanos: c_int = 0;
        let status = unsafe {
            (self.get_iq)(
                handle,
                out.as_mut_ptr().cast(),
                pairs,
                std::ptr::null_mut(),
                0,
                ffi::FALSE,
                &raw mut remaining,
                &raw mut lost,
                &raw mut seconds,
                &raw mut nanos,
            )
        };
        Fetched {
            status,
            lost: lost != 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_device_type_has_its_model_name() {
        assert_eq!(model(ffi::BB_TYPE_BB60A), "BB60A");
        assert_eq!(model(ffi::BB_TYPE_BB60D), "BB60D");
        assert_eq!(model(99), "BB60");
    }

    #[test]
    fn the_reference_input_is_port_one_of_a_bb60c_or_bb60d() {
        assert_eq!(port_word("BB60C", Reference::External), Some(0x8));
        assert_eq!(port_word("BB60D", Reference::External), Some(1));
        assert_eq!(port_word("BB60D", Reference::Internal), Some(0));
        assert_eq!(port_word("BB60A", Reference::External), None);
    }
}
