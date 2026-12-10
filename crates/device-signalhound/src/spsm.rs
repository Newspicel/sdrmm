use std::ffi::c_int;

use crate::{
    api::{Adapter, Fetched, Refused},
    caps::bandwidth_for,
    ffi::{self, step},
    model::{Family, Found, Reference, Setup},
};

const LIST_ROOM: usize = 16;

/// What the SP and SM APIs do each in their own way.
enum Own {
    Sp {
        list: ffi::SpListFn,
        software_filter: ffi::SetIntFn,
        bandwidth: ffi::SetDoubleFn,
    },
    Sm {
        list: ffi::SmListFn,
        base_rate: ffi::SetIntFn,
        bandwidth: ffi::SmBandwidthFn,
    },
}

/// The SP API (SP145) and the SM API (SM200A, SM200B and SM435B on USB), which share their
/// shape. The SP side runs on an SP145; the SM side is written from its API manual.
pub struct SpSmAdapter {
    own: Own,
    error_string: ffi::ErrorStringFn,
    version: ffi::VersionFn,
    open: ffi::OpenBySerialFn,
    close: ffi::DeviceFn,
    abort: ffi::DeviceFn,
    attenuator: ffi::SetIntFn,
    level: ffi::SetDoubleFn,
    center: ffi::SetDoubleFn,
    decimation: ffi::SetIntFn,
    data_type: ffi::SetIntFn,
    reference: ffi::SetIntFn,
    configure: ffi::SetIntFn,
    parameters: ffi::IqParametersFn,
    get_iq: ffi::GetIqFn,
    _library: libloading::Library,
}

/// The SM200C and SM435C stream over Ethernet, which this driver does not speak.
fn sm_model(kind: c_int) -> Option<&'static str> {
    match kind {
        ffi::SM_TYPE_SM200A => Some("SM200A"),
        ffi::SM_TYPE_SM200B => Some("SM200B"),
        ffi::SM_TYPE_SM435B => Some("SM435B"),
        ffi::SM_TYPE_SM200C | ffi::SM_TYPE_SM435C => None,
        _ => Some("SM200"),
    }
}

fn tolerated(status: ffi::Status, what: &str) {
    if status < 0 {
        tracing::warn!("{what} was refused (status {status}); the analyser keeps its own");
    }
}

impl SpSmAdapter {
    pub fn bind(family: Family, library: libloading::Library) -> Result<Self, String> {
        let prefix = family.tag();
        let named = |name: &str| format!("{prefix}{name}");
        let own = if family == Family::Sp {
            Own::Sp {
                list: ffi::entry(&library, "spGetDeviceList")?,
                software_filter: ffi::entry(&library, "spSetIQSoftwareFilter")?,
                bandwidth: ffi::entry(&library, "spSetIQBandwidth")?,
            }
        } else {
            Own::Sm {
                list: ffi::entry(&library, "smGetDeviceList2")?,
                base_rate: ffi::entry(&library, "smSetIQBaseSampleRate")?,
                bandwidth: ffi::entry(&library, "smSetIQBandwidth")?,
            }
        };
        Ok(Self {
            own,
            error_string: ffi::entry(&library, &named("GetErrorString"))?,
            version: ffi::entry(&library, &named("GetAPIVersion"))?,
            open: ffi::entry(&library, &named("OpenDeviceBySerial"))?,
            close: ffi::entry(&library, &named("CloseDevice"))?,
            abort: ffi::entry(&library, &named("Abort"))?,
            attenuator: ffi::entry(&library, &named("SetAttenuator"))?,
            level: ffi::entry(&library, &named("SetRefLevel"))?,
            center: ffi::entry(&library, &named("SetIQCenterFreq"))?,
            decimation: ffi::entry(&library, &named("SetIQSampleRate"))?,
            data_type: ffi::entry(&library, &named("SetIQDataType"))?,
            reference: ffi::entry(&library, &named("SetReference"))?,
            configure: ffi::entry(&library, &named("Configure"))?,
            parameters: ffi::entry(&library, &named("GetIQParameters"))?,
            get_iq: ffi::entry(&library, &named("GetIQ"))?,
            _library: library,
        })
    }

    fn found(&self, serial: i32, model: &str) -> Found {
        Found {
            family: self.family(),
            serial,
            model: model.to_string(),
        }
    }

    fn filter(&self, handle: i32, bandwidth_hz: f64) {
        match &self.own {
            Own::Sp {
                software_filter,
                bandwidth,
                ..
            } => unsafe {
                tolerated(software_filter(handle, ffi::TRUE), "the software filter");
                tolerated(bandwidth(handle, bandwidth_hz), "the IQ bandwidth");
            },
            Own::Sm { bandwidth, .. } => unsafe {
                tolerated(
                    bandwidth(handle, ffi::TRUE, bandwidth_hz),
                    "the IQ bandwidth",
                );
            },
        }
    }
}

impl Adapter for SpSmAdapter {
    fn family(&self) -> Family {
        match self.own {
            Own::Sp { .. } => Family::Sp,
            Own::Sm { .. } => Family::Sm,
        }
    }

    fn version(&self) -> String {
        ffi::text(unsafe { (self.version)() }).unwrap_or_default()
    }

    fn error_text(&self, status: ffi::Status) -> Option<String> {
        ffi::text(unsafe { (self.error_string)(status) })
    }

    /// The count goes in as the room there is, for the API that reads it.
    fn list(&self) -> Result<Vec<Found>, ffi::Status> {
        let mut serials: [c_int; LIST_ROOM] = [0; LIST_ROOM];
        let mut kinds: [c_int; LIST_ROOM] = [0; LIST_ROOM];
        let mut count = LIST_ROOM as c_int;
        let status = match &self.own {
            Own::Sp { list, .. } => unsafe { list(serials.as_mut_ptr(), &raw mut count) },
            Own::Sm { list, .. } => unsafe {
                list(serials.as_mut_ptr(), kinds.as_mut_ptr(), &raw mut count)
            },
        };
        if status < 0 {
            return Err(status);
        }
        let count = usize::try_from(count).unwrap_or(0).min(LIST_ROOM);
        Ok((0..count)
            .filter_map(|index| {
                let model = match self.own {
                    Own::Sp { .. } => Some("SP145"),
                    Own::Sm { .. } => sm_model(kinds[index]),
                };
                model.map(|model| self.found(serials[index], model))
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

    fn set_up(&self, handle: i32, _model: &str, setup: &Setup, port: bool) -> Result<(), Refused> {
        let source = match setup.reference {
            Reference::Internal => ffi::REFERENCE_INTERNAL,
            Reference::External => ffi::REFERENCE_EXTERNAL,
        };
        unsafe {
            if let Own::Sm { base_rate, .. } = &self.own {
                tolerated(
                    base_rate(handle, ffi::SM_BASE_RATE_NATIVE),
                    "the 50 MS/s base rate",
                );
            }
            step(
                (self.attenuator)(handle, ffi::AUTO),
                "leaving the attenuator to the analyser",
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
                (self.decimation)(handle, 1 << setup.halvings),
                "setting the IQ rate",
            )?;
            step(
                (self.data_type)(handle, ffi::DATA_32FC),
                "setting the sample type",
            )?;
            if port {
                step(
                    (self.reference)(handle, source),
                    "switching the frequency reference",
                )?;
            }
        }
        self.filter(handle, bandwidth_for(self.family(), setup.halvings));
        Ok(())
    }

    fn initiate(&self, handle: i32) -> ffi::Status {
        let mode = match self.own {
            Own::Sp { .. } => ffi::SP_MODE_IQ_STREAMING,
            Own::Sm { .. } => ffi::SM_MODE_IQ_STREAMING,
        };
        unsafe { (self.configure)(handle, mode) }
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
        let mut nanos: i64 = 0;
        let mut lost: c_int = 0;
        let mut remaining: c_int = 0;
        let status = unsafe {
            (self.get_iq)(
                handle,
                out.as_mut_ptr().cast(),
                pairs,
                std::ptr::null_mut(),
                0,
                &raw mut nanos,
                ffi::FALSE,
                &raw mut lost,
                &raw mut remaining,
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
    fn only_the_usb_models_of_the_sm_family_are_listed() {
        assert_eq!(sm_model(ffi::SM_TYPE_SM200A), Some("SM200A"));
        assert_eq!(sm_model(ffi::SM_TYPE_SM435B), Some("SM435B"));
        assert_eq!(sm_model(ffi::SM_TYPE_SM200C), None);
        assert_eq!(sm_model(ffi::SM_TYPE_SM435C), None);
    }
}
