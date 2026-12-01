use std::sync::Arc;

use sdrmm_device::{
    Capture, CaptureConfig, DeviceDriver, DeviceError, RxSink, SdrDevice, single_rx_sink,
};
use sdrmm_wire::{
    BackendReach, BackendSpec, Capabilities, CheckStatus, DeviceBackend, DeviceInfo,
    DeviceSettings, DoctorCheck, ExtraValue, GainValue, UsbIdentity,
};

mod api;
mod bb;
mod caps;
mod ffi;
#[cfg(test)]
mod hardware;
mod link;
mod model;
mod settings;
mod spsm;
mod stream;
#[cfg(test)]
mod testing;
#[cfg(test)]
mod tests;

pub use api::{Hound, OVERRIDE_VAR, shared};
use caps::{GAIN, INPUT, halvings_for, level_for_gain, rx_scale};
use link::Link;
pub use model::{DRIVER_ID, Family};
use model::{Found, Reference, Setup};
use stream::{FloatConverter, Gauge, RxRadio};

const USB_VENDOR: u16 = 0x2817;
const STARTUP_CENTER_HZ: f64 = 100e6;
const STARTUP_SAMPLE_RATE_HZ: f64 = 1_250_000.0;
const STARTUP_LEVEL_DBM: f64 = -20.0;
const DOWNLOAD: &str = "https://signalhound.com/spike/";

/// One family's library as the health check reports it.
#[derive(Clone, Debug)]
pub struct Loaded {
    pub family: Family,
    pub version: String,
    pub library: String,
}

fn loaded(apis: &[Arc<dyn Hound>]) -> Vec<Loaded> {
    apis.iter()
        .map(|api| Loaded {
            family: api.family(),
            version: api.version(),
            library: api.library_path().display().to_string(),
        })
        .collect()
}

#[must_use]
pub fn health(loaded: &[Loaded]) -> DoctorCheck {
    let installed = !loaded.is_empty();
    let detail = loaded
        .iter()
        .map(|api| {
            format!(
                "{} API version {}\nlibrary: {}",
                api.family.name(),
                api.version,
                api.library
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    DoctorCheck {
        id: "signalhound.api".to_string(),
        name: "Signal Hound API".to_string(),
        status: if installed {
            CheckStatus::Ok
        } else {
            CheckStatus::Warn
        },
        detail: if installed {
            detail
        } else {
            "not installed".to_string()
        },
        hint: (!installed).then(|| {
            format!(
                "Signal Hound analysers need the API libraries that come with Spike from \
                 {DOWNLOAD}, which are not part of this package. Set {OVERRIDE_VAR} to their \
                 folder if they are installed elsewhere."
            )
        }),
    }
}

#[derive(Default)]
pub struct SignalHoundDriver {
    apis: Option<Vec<Arc<dyn Hound>>>,
}

impl SignalHoundDriver {
    #[must_use]
    pub fn new() -> Self {
        Self { apis: None }
    }

    #[must_use]
    pub fn with_apis(apis: Vec<Arc<dyn Hound>>) -> Self {
        Self { apis: Some(apis) }
    }

    fn apis(&self) -> Vec<Arc<dyn Hound>> {
        match &self.apis {
            Some(apis) => apis.clone(),
            None => Family::ALL
                .into_iter()
                .filter_map(|family| shared(family).ok())
                .collect(),
        }
    }

    fn list(&self) -> Vec<(Arc<dyn Hound>, Found)> {
        let mut all = Vec::new();
        for api in self.apis() {
            match api.devices() {
                Ok(found) => all.extend(found.into_iter().map(|found| (api.clone(), found))),
                Err(error) => {
                    tracing::warn!(
                        "Signal Hound {} search failed: {error}",
                        api.family().name()
                    );
                }
            }
        }
        all
    }
}

impl DeviceDriver for SignalHoundDriver {
    fn id(&self) -> DeviceBackend {
        DRIVER_ID
    }

    fn spec(&self) -> BackendSpec {
        BackendSpec::new(DRIVER_ID, "Signal Hound", BackendReach::Local).usb([UsbIdentity::new(
            USB_VENDOR,
            None,
            "Signal Hound",
        )])
    }

    fn health(&self) -> Option<DoctorCheck> {
        if self.apis.is_none() && !api::platform_supported() {
            return None;
        }
        Some(health(&loaded(&self.apis())))
    }

    fn probe(&self) -> Vec<DeviceInfo> {
        self.list()
            .iter()
            .map(|(_, found)| found.describe())
            .collect()
    }

    fn open(&self, info: &DeviceInfo) -> Result<Box<dyn SdrDevice>, DeviceError> {
        let (api, found) = self
            .list()
            .into_iter()
            .find(|(_, found)| found.key() == info.key)
            .ok_or_else(|| DeviceError::NotFound(info.id()))?;
        Ok(Box::new(SignalHoundDevice::open(api, &found)?))
    }
}

pub struct SignalHoundDevice {
    link: Arc<Link>,
    capabilities: Capabilities,
    settings: DeviceSettings,
    gauge: Arc<Gauge>,
    radio: Arc<RxRadio>,
    capture: Capture<RxRadio>,
}

fn startup(capabilities: &Capabilities) -> DeviceSettings {
    let rates = &capabilities.sample_rates;
    let rate = rates
        .iter()
        .copied()
        .find(|rate| *rate >= STARTUP_SAMPLE_RATE_HZ)
        .or(rates.last().copied());
    DeviceSettings {
        center_hz: Some(STARTUP_CENTER_HZ),
        sample_rate: rate,
        antenna: Some(INPUT.to_string()),
        gains: vec![GainValue {
            stage: GAIN.to_string(),
            value_db: -STARTUP_LEVEL_DBM,
        }],
        extra: capabilities
            .extra
            .iter()
            .map(|extra| ExtraValue {
                name: extra.name().to_string(),
                value: Reference::Internal.name().into(),
            })
            .collect(),
        ..DeviceSettings::default()
    }
}

impl SignalHoundDevice {
    fn open(api: Arc<dyn Hound>, found: &Found) -> Result<Self, DeviceError> {
        let capabilities = caps::capabilities(found);
        let settings = startup(&capabilities);
        let setup = Setup {
            center_hz: STARTUP_CENTER_HZ,
            halvings: settings
                .sample_rate
                .and_then(|rate| halvings_for(found.family, rate))
                .unwrap_or(0),
            level_dbm: STARTUP_LEVEL_DBM,
            reference: Reference::Internal,
        };
        let link = Arc::new(Link::connect(api, found, setup)?);
        let gauge = Arc::new(Gauge::default());
        let this = Self {
            radio: Arc::new(RxRadio::new(link.clone(), gauge.clone())),
            link,
            capabilities,
            settings,
            gauge,
            capture: Capture::new(),
        };
        this.refresh();
        Ok(this)
    }

    fn refresh(&self) {
        let level = self
            .settings
            .gain(GAIN)
            .map_or(STARTUP_LEVEL_DBM, level_for_gain);
        let rate = self.settings.sample_rate.unwrap_or(STARTUP_SAMPLE_RATE_HZ);
        self.gauge.set(rx_scale(level), rate);
    }
}

impl SdrDevice for SignalHoundDevice {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    fn settings(&self) -> &DeviceSettings {
        &self.settings
    }

    fn apply(&mut self, delta: &DeviceSettings) -> Result<(), DeviceError> {
        let family = self.link.found.family;
        settings::validate(delta, &self.capabilities, family)?;
        let changed = settings::changes(delta, &self.settings);
        if changed == DeviceSettings::default() {
            return Ok(());
        }
        let setup = settings::merged(self.link.setup(), &changed, family);
        let streamed = self.link.retune(setup)?;
        self.settings.merge_from(&changed);
        if streamed.is_some() {
            self.settings.sample_rate = streamed;
        }
        self.refresh();
        Ok(())
    }

    fn rx_start(&mut self, sinks: Vec<RxSink>) -> Result<(), DeviceError> {
        let sink = single_rx_sink(sinks)?;
        self.refresh();
        let config = CaptureConfig::new("sdrmm-signalhound-rx", "Signal Hound")
            .with_sample_rate(self.settings.sample_rate);
        self.capture.start(
            self.radio.clone(),
            FloatConverter::new(self.gauge.clone()),
            sink,
            config,
        )
    }

    fn rx_stop(&mut self) {
        self.capture.stop();
    }
}

impl Drop for SignalHoundDevice {
    fn drop(&mut self) {
        self.capture.stop();
    }
}
