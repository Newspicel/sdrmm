use std::collections::HashMap;

use sdrmm_wire::{
    BackendSpec, CheckStatus, DeviceBackend, DeviceInfo, DoctorCheck, UnreachedRadio, UsbIdentity,
};

use crate::{DeviceDriver, DeviceError, SdrDevice};

#[derive(Default)]
pub struct DeviceRegistry {
    drivers: Vec<(u8, Box<dyn DeviceDriver>)>,
    checks: Vec<DoctorCheck>,
}

impl DeviceRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, priority: u8, driver: Box<dyn DeviceDriver>) {
        self.drivers.push((priority, driver));
    }

    #[must_use]
    pub fn driver_ids(&self) -> Vec<(u8, DeviceBackend)> {
        self.drivers.iter().map(|(p, d)| (*p, d.id())).collect()
    }

    /// Every registered backend's spec, the highest priority first, one per backend.
    #[must_use]
    pub fn specs(&self) -> Vec<BackendSpec> {
        let mut ranked: Vec<&(u8, Box<dyn DeviceDriver>)> = self.drivers.iter().collect();
        ranked.sort_by_key(|(priority, _)| std::cmp::Reverse(*priority));
        let mut specs: Vec<BackendSpec> = Vec::new();
        for (_, driver) in ranked {
            let spec = driver.spec();
            if !specs.iter().any(|known| known.backend == spec.backend) {
                specs.push(spec);
            }
        }
        specs
    }

    #[must_use]
    pub fn spec(&self, backend: DeviceBackend) -> Option<BackendSpec> {
        self.specs()
            .into_iter()
            .find(|spec| spec.backend == backend)
    }

    /// The USB devices the drivers speak to, the winning driver's name first where two claim one.
    #[must_use]
    pub fn usb_identities(&self) -> Vec<UsbIdentity> {
        self.specs().into_iter().flat_map(|spec| spec.usb).collect()
    }

    /// A finding about how the registry was built, such as a plugin that did not load, reported
    /// with the drivers' own health.
    pub fn add_check(&mut self, check: DoctorCheck) {
        self.checks.push(check);
    }

    #[must_use]
    pub fn health(&self) -> Vec<DoctorCheck> {
        self.checks
            .iter()
            .cloned()
            .chain(
                self.drivers
                    .iter()
                    .filter_map(|(_, driver)| driver.health()),
            )
            .collect()
    }

    /// The radios in `attached` (vendor, product) whose driver reports itself unready, so a
    /// radio a missing vendor library hides is still shown, with the check that would fix it.
    #[must_use]
    pub fn unreached(&self, attached: &[(u16, u16)]) -> Vec<UnreachedRadio> {
        let mut unreached: Vec<UnreachedRadio> = Vec::new();
        for (_, driver) in &self.drivers {
            let spec = driver.spec();
            if unreached.iter().any(|radio| radio.backend == spec.backend) {
                continue;
            }
            let Some(name) = attached_name(&spec.usb, attached) else {
                continue;
            };
            let Some(mut check) = driver.health().filter(|c| c.status != CheckStatus::Ok) else {
                continue;
            };
            check.status = CheckStatus::Fail;
            check.detail = format!("{}\n{name} attached", check.detail);
            unreached.push(UnreachedRadio {
                backend: spec.backend,
                name,
                check,
            });
        }
        unreached
    }

    #[must_use]
    pub fn probe_all(&self) -> Vec<DeviceInfo> {
        self.collect(|driver| driver.probe())
    }

    /// Searches every driver as far as it reaches, network radios included. Costs seconds.
    #[must_use]
    pub fn probe_all_deep(&self) -> Vec<DeviceInfo> {
        self.collect(|driver| driver.probe_deep())
    }

    /// What each driver finds and how long it takes, for reporting where a slow search goes.
    #[must_use]
    pub fn probe_timings(&self) -> Vec<(DeviceBackend, usize, std::time::Duration)> {
        self.drivers
            .iter()
            .map(|(_, driver)| {
                let started = std::time::Instant::now();
                let found = driver.probe_deep().len();
                (driver.id(), found, started.elapsed())
            })
            .collect()
    }

    fn collect(&self, probe: impl Fn(&dyn DeviceDriver) -> Vec<DeviceInfo>) -> Vec<DeviceInfo> {
        let mut by_serial: HashMap<String, (u8, DeviceBackend, Vec<DeviceInfo>)> = HashMap::new();
        let mut serialless: Vec<DeviceInfo> = Vec::new();

        for (priority, driver) in &self.drivers {
            for info in probe(&**driver) {
                match &info.serial {
                    Some(serial) => {
                        let entry = by_serial.entry(serial.clone());
                        match entry {
                            std::collections::hash_map::Entry::Occupied(mut e) => {
                                let (winning_priority, winning_driver, variants) = e.get_mut();
                                if *priority > *winning_priority {
                                    *winning_priority = *priority;
                                    *winning_driver = driver.id();
                                    variants.clear();
                                    variants.push(info);
                                } else if *priority == *winning_priority
                                    && driver.id() == *winning_driver
                                    && !variants.iter().any(|known| known.key == info.key)
                                {
                                    variants.push(info);
                                }
                            }
                            std::collections::hash_map::Entry::Vacant(e) => {
                                e.insert((*priority, driver.id(), vec![info]));
                            }
                        }
                    }
                    None => serialless.push(info),
                }
            }
        }

        let mut out: Vec<DeviceInfo> = by_serial
            .into_values()
            .flat_map(|(_, _, variants)| variants)
            .collect();
        out.extend(serialless);
        out.sort_by_key(DeviceInfo::id);
        out
    }

    pub fn open(&self, device_id: &str) -> Result<(DeviceInfo, Box<dyn SdrDevice>), DeviceError> {
        let (driver, info) = self
            .find(device_id)
            .ok_or_else(|| DeviceError::NotFound(device_id.to_string()))?;
        let device = driver.open(&info)?;
        Ok((info, device))
    }

    #[must_use]
    pub fn resolve(&self, device_id: &str) -> Option<DeviceInfo> {
        let (driver_id, key) = split_device_id(device_id)?;
        self.drivers
            .iter()
            .filter(|(_, driver)| driver.id() == driver_id)
            .find_map(|(_, driver)| driver.resolve(key))
    }

    /// Every radio adopted by address, by device id.
    #[must_use]
    pub fn adopted(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .drivers
            .iter()
            .flat_map(|(_, driver)| {
                let backend = driver.id();
                driver
                    .adopted()
                    .into_iter()
                    .map(move |key| format!("{backend}:{key}"))
            })
            .collect();
        ids.sort();
        ids.dedup();
        ids
    }

    /// Drops a radio adopted by address. False when no driver adopted that id.
    pub fn forget(&self, device_id: &str) -> bool {
        let Some((driver_id, key)) = split_device_id(device_id) else {
            return false;
        };
        self.drivers
            .iter()
            .filter(|(_, driver)| driver.id() == driver_id)
            .fold(false, |forgot, (_, driver)| driver.forget(key) || forgot)
    }

    pub fn write_serial(
        &self,
        device_id: &str,
        serial: Option<&str>,
    ) -> Result<String, DeviceError> {
        let not_found = || DeviceError::NotFound(device_id.to_string());
        let (driver_id, key) = split_device_id(device_id).ok_or_else(not_found)?;
        self.drivers
            .iter()
            .find(|(_, driver)| driver.id() == driver_id)
            .ok_or_else(not_found)?
            .1
            .write_serial(key, serial)
    }

    /// The cheap listing first: a deep search costs seconds, and an attached radio needs none.
    fn find(&self, device_id: &str) -> Option<(&dyn DeviceDriver, DeviceInfo)> {
        let (driver_id, key) = split_device_id(device_id)?;
        let matching = || {
            self.drivers
                .iter()
                .filter(move |(_, driver)| driver.id() == driver_id)
                .map(|(_, driver)| &**driver)
        };
        let listed = |search: fn(&dyn DeviceDriver) -> Vec<DeviceInfo>| {
            matching().find_map(|driver| {
                let info = search(driver).into_iter().find(|d| d.key == key)?;
                Some((driver, info))
            })
        };
        listed(|driver| driver.probe())
            .or_else(|| listed(|driver| driver.probe_deep()))
            .or_else(|| matching().find_map(|driver| Some((driver, driver.resolve(key)?))))
    }
}

fn attached_name(identities: &[UsbIdentity], attached: &[(u16, u16)]) -> Option<String> {
    identities
        .iter()
        .find(|identity| {
            attached
                .iter()
                .any(|&(vendor, product)| identity.matches(vendor, product))
        })
        .map(|identity| identity.name.clone())
}

fn split_device_id(device_id: &str) -> Option<(DeviceBackend, &str)> {
    let (driver, key) = device_id.split_once(':')?;
    Some((DeviceBackend::parse(driver)?, key))
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    use sdrmm_wire::{Capabilities, DcArtifact, DeviceSettings, Duplex, StreamScope};

    use super::*;
    use crate::{RxSink, lock};

    struct Fake {
        id: DeviceBackend,
        probed: Mutex<Vec<DeviceInfo>>,
        adopts: bool,
    }

    impl Fake {
        fn new(id: DeviceBackend, keys: &[&str]) -> Self {
            Self {
                id,
                probed: Mutex::new(keys.iter().map(|key| info(id, key)).collect()),
                adopts: false,
            }
        }

        fn adopting(id: DeviceBackend) -> Self {
            Self {
                id,
                probed: Mutex::new(Vec::new()),
                adopts: true,
            }
        }
    }

    fn info(driver: DeviceBackend, key: &str) -> DeviceInfo {
        DeviceInfo {
            driver,
            key: key.to_string(),
            label: format!("{driver} {key}"),
            serial: None,
            profile: None,
        }
    }

    impl DeviceDriver for Fake {
        fn id(&self) -> DeviceBackend {
            self.id
        }

        fn probe(&self) -> Vec<DeviceInfo> {
            lock(&self.probed).clone()
        }

        fn open(&self, _info: &DeviceInfo) -> Result<Box<dyn SdrDevice>, DeviceError> {
            Ok(Box::new(FakeDevice))
        }

        fn resolve(&self, key: &str) -> Option<DeviceInfo> {
            if !self.adopts {
                return None;
            }
            let canonical = info(self.id, &key.to_ascii_lowercase());
            let mut probed = lock(&self.probed);
            if !probed.iter().any(|d| d.key == canonical.key) {
                probed.push(canonical.clone());
            }
            Some(canonical)
        }
    }

    struct FakeDevice;

    impl SdrDevice for FakeDevice {
        fn capabilities(&self) -> &Capabilities {
            static CAPS: std::sync::OnceLock<Capabilities> = std::sync::OnceLock::new();
            CAPS.get_or_init(|| Capabilities {
                freq_ranges: Vec::new(),
                sample_rates: Vec::new(),
                sample_rate_ranges: Vec::new(),
                gains: Vec::new(),
                antennas: Vec::new(),
                bandwidths: Vec::new(),
                bandwidth_ranges: Vec::new(),
                bandwidth_auto: false,
                bias_tee: false,
                agc: sdrmm_wire::Agc::None,
                extra: Vec::new(),
                ppm: false,
                duplex: Duplex::RxOnly,
                rx_streams: 1,
                tx_streams: 0,
                per_stream: StreamScope::default(),
                directional: None,
                dc_artifact: DcArtifact::Operator,
                hardware_sweep: false,
                coherence: sdrmm_wire::Coherence::None,
                noise_source: sdrmm_wire::NoiseSource::None,
                retune_keeps_phase: false,
                rx_inputs: Vec::new(),
                clean_fraction: None,
                bank: None,
            })
        }

        fn settings(&self) -> &DeviceSettings {
            static SETTINGS: std::sync::OnceLock<DeviceSettings> = std::sync::OnceLock::new();
            SETTINGS.get_or_init(DeviceSettings::default)
        }

        fn apply(&mut self, _settings: &DeviceSettings) -> Result<(), DeviceError> {
            Ok(())
        }

        fn rx_start(&mut self, _sinks: Vec<RxSink>) -> Result<(), DeviceError> {
            Ok(())
        }

        fn rx_stop(&mut self) {}
    }

    fn registry<D: DeviceDriver + 'static>(drivers: impl IntoIterator<Item = D>) -> DeviceRegistry {
        let mut registry = DeviceRegistry::new();
        for driver in drivers {
            registry.register(10, Box::new(driver));
        }
        registry
    }

    fn serial_info(driver: DeviceBackend, key: &str, serial: &str) -> DeviceInfo {
        DeviceInfo {
            serial: Some(serial.to_string()),
            ..info(driver, key)
        }
    }

    struct Searching {
        near: Fake,
        far: DeviceInfo,
        searches: Arc<AtomicUsize>,
    }

    impl DeviceDriver for Searching {
        fn id(&self) -> DeviceBackend {
            self.near.id
        }

        fn probe(&self) -> Vec<DeviceInfo> {
            self.near.probe()
        }

        fn probe_deep(&self) -> Vec<DeviceInfo> {
            self.searches.fetch_add(1, Ordering::Relaxed);
            vec![self.far.clone()]
        }

        fn open(&self, info: &DeviceInfo) -> Result<Box<dyn SdrDevice>, DeviceError> {
            self.near.open(info)
        }
    }

    #[test]
    fn only_a_radio_the_cheap_listing_misses_costs_a_deep_search() {
        let id = DeviceBackend::RTLSDR;
        let searches = Arc::new(AtomicUsize::new(0));
        let registry = registry([Searching {
            near: Fake::new(id, &["near"]),
            far: info(id, "far"),
            searches: searches.clone(),
        }]);
        registry.open("rtlsdr:near").unwrap();
        assert_eq!(searches.load(Ordering::Relaxed), 0);
        registry.open("rtlsdr:far").unwrap();
        assert_eq!(searches.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn a_serial_goes_to_the_named_driver_which_may_refuse_it() {
        let registry = registry([Fake::new(DeviceBackend::RTLSDR, &["one"])]);
        assert!(matches!(
            registry.write_serial("rtlsdr:one", None),
            Err(DeviceError::Unsupported(text))
                if text == "rtlsdr radios keep their factory serial"
        ));
        for missing in ["hackrf:one", "no-colon", "nosuch:one"] {
            assert!(matches!(
                registry.write_serial(missing, Some("7")),
                Err(DeviceError::NotFound(_))
            ));
        }
    }

    #[test]
    fn health_gathers_what_the_drivers_report_and_skips_the_quiet_ones() {
        struct Ailing;

        impl DeviceDriver for Ailing {
            fn id(&self) -> DeviceBackend {
                DeviceBackend::SDRPLAY
            }

            fn probe(&self) -> Vec<DeviceInfo> {
                Vec::new()
            }

            fn open(&self, _info: &DeviceInfo) -> Result<Box<dyn SdrDevice>, DeviceError> {
                Err(DeviceError::NotFound("ailing".to_string()))
            }

            fn health(&self) -> Option<DoctorCheck> {
                Some(DoctorCheck {
                    id: "ailing.library".to_string(),
                    name: "Ailing SDK".to_string(),
                    status: sdrmm_wire::CheckStatus::Warn,
                    detail: "not installed".to_string(),
                    hint: None,
                })
            }
        }

        let mut registry = DeviceRegistry::new();
        registry.register(1, Box::new(Fake::new(DeviceBackend::RTLSDR, &["one"])));
        registry.register(2, Box::new(Ailing));
        let reported: Vec<String> = registry
            .health()
            .into_iter()
            .map(|check| check.id)
            .collect();
        assert_eq!(reported, ["ailing.library"]);
    }

    struct Unready(CheckStatus);

    impl DeviceDriver for Unready {
        fn id(&self) -> DeviceBackend {
            DeviceBackend::SDRPLAY
        }

        fn spec(&self) -> BackendSpec {
            BackendSpec::bare(self.id()).usb([UsbIdentity::new(0x1df7, None, "SDRplay RSP")])
        }

        fn probe(&self) -> Vec<DeviceInfo> {
            Vec::new()
        }

        fn open(&self, _info: &DeviceInfo) -> Result<Box<dyn SdrDevice>, DeviceError> {
            Err(DeviceError::NotFound("unready".to_string()))
        }

        fn health(&self) -> Option<DoctorCheck> {
            Some(DoctorCheck {
                id: "sdrplay.api".to_string(),
                name: "SDRplay API".to_string(),
                status: self.0,
                detail: "not installed".to_string(),
                hint: Some("install it".to_string()),
            })
        }
    }

    #[test]
    fn an_attached_radio_its_driver_cannot_reach_is_reported_as_a_fault() {
        let registry = registry([Unready(CheckStatus::Warn)]);
        let unreached = registry.unreached(&[(0x0bda, 0x2838), (0x1df7, 0x3010)]);
        assert_eq!(unreached.len(), 1);
        assert_eq!(unreached[0].backend, DeviceBackend::SDRPLAY);
        assert_eq!(unreached[0].name, "SDRplay RSP");
        assert_eq!(unreached[0].check.status, CheckStatus::Fail);
        assert_eq!(
            unreached[0].check.detail,
            "not installed\nSDRplay RSP attached"
        );
    }

    #[test]
    fn a_ready_driver_or_an_empty_bus_reaches_everything() {
        assert!(
            registry([Unready(CheckStatus::Ok)])
                .unreached(&[(0x1df7, 0x3010)])
                .is_empty()
        );
        assert!(
            registry([Unready(CheckStatus::Warn)])
                .unreached(&[(0x0bda, 0x2838)])
                .is_empty()
        );
    }

    #[test]
    fn open_finds_a_probed_device() {
        let registry = registry([Fake::new(DeviceBackend::RTLSDR, &["one", "two"])]);
        let (info, _) = registry.open("rtlsdr:two").expect("probed device");
        assert_eq!(info.id(), "rtlsdr:two");
    }

    #[test]
    fn a_key_no_probe_reports_is_not_found_unless_the_driver_adopts_it() {
        let registry = registry([Fake::new(DeviceBackend::RTLSDR, &["one"])]);
        assert!(matches!(
            registry.open("rtlsdr:missing"),
            Err(DeviceError::NotFound(_))
        ));
        assert!(registry.resolve("rtlsdr:missing").is_none());
    }

    #[test]
    fn an_adopted_key_opens_and_then_appears_in_the_probe() {
        let registry = registry([Fake::adopting(DeviceBackend::RTLTCP)]);
        assert!(registry.probe_all().is_empty());
        let (info, _) = registry.open("rtltcp:Host:1234").expect("adopted endpoint");
        assert_eq!(
            info.id(),
            "rtltcp:host:1234",
            "the canonical key comes back"
        );
        assert_eq!(
            registry
                .probe_all()
                .iter()
                .map(DeviceInfo::id)
                .collect::<Vec<_>>(),
            vec!["rtltcp:host:1234".to_string()]
        );
        registry.open("rtltcp:host:1234").expect("now probed");
    }

    #[test]
    fn resolve_adopts_without_opening() {
        let registry = registry([Fake::adopting(DeviceBackend::RTLTCP)]);
        let info = registry.resolve("rtltcp:HOST:1234").expect("adopted");
        assert_eq!(info.id(), "rtltcp:host:1234");
        assert_eq!(registry.probe_all().len(), 1);
        assert!(registry.resolve("hackrf:host:1234").is_none());
        assert!(registry.resolve("no-colon").is_none());
        assert!(registry.resolve("nosuch:host").is_none());
    }

    #[test]
    fn a_probed_device_wins_over_an_adopting_driver_with_the_same_id() {
        let registry = registry([
            Fake::adopting(DeviceBackend::RTLSDR),
            Fake::new(DeviceBackend::RTLSDR, &["real"]),
        ]);
        let (info, _) = registry.open("rtlsdr:real").expect("the probed one");
        assert_eq!(info.label, "rtlsdr real");
    }

    #[test]
    fn one_driver_can_expose_multiple_addresses_for_a_serial() {
        let variants = Fake {
            id: DeviceBackend::SOAPY,
            probed: Mutex::new(vec![
                serial_info(DeviceBackend::SOAPY, "123456@ST", "123456"),
                serial_info(DeviceBackend::SOAPY, "123456@DT", "123456"),
            ]),
            adopts: false,
        };
        let registry = registry([variants]);

        assert_eq!(
            registry
                .probe_all()
                .iter()
                .map(DeviceInfo::id)
                .collect::<Vec<_>>(),
            vec!["soapy:123456@DT", "soapy:123456@ST"]
        );
    }

    #[test]
    fn a_higher_priority_backend_still_wins_a_shared_serial() {
        let soapy = Fake {
            id: DeviceBackend::SOAPY,
            probed: Mutex::new(vec![
                serial_info(DeviceBackend::SOAPY, "123456@ST", "123456"),
                serial_info(DeviceBackend::SOAPY, "123456@DT", "123456"),
            ]),
            adopts: false,
        };
        let native = Fake {
            id: DeviceBackend::HACKRF,
            probed: Mutex::new(vec![serial_info(DeviceBackend::HACKRF, "123456", "123456")]),
            adopts: false,
        };
        let mut registry = DeviceRegistry::new();
        registry.register(10, Box::new(soapy));
        registry.register(20, Box::new(native));

        assert_eq!(
            registry
                .probe_all()
                .iter()
                .map(DeviceInfo::id)
                .collect::<Vec<_>>(),
            vec!["hackrf:123456"]
        );
    }

    struct Specced(BackendSpec);

    impl DeviceDriver for Specced {
        fn id(&self) -> DeviceBackend {
            self.0.backend
        }

        fn spec(&self) -> BackendSpec {
            self.0.clone()
        }

        fn probe(&self) -> Vec<DeviceInfo> {
            Vec::new()
        }

        fn open(&self, _info: &DeviceInfo) -> Result<Box<dyn SdrDevice>, DeviceError> {
            Ok(Box::new(FakeDevice))
        }
    }

    fn usb_spec(id: &str, name: &str) -> BackendSpec {
        BackendSpec::new(DeviceBackend::new(id), id, sdrmm_wire::BackendReach::Local)
            .usb([UsbIdentity::new(0x2f72, Some(0x0060), name)])
    }

    #[test]
    fn the_registry_serves_every_registered_spec() {
        let mut registry = DeviceRegistry::new();
        registry.register(25, Box::new(Specced(usb_spec("one", "One"))));
        registry.register(10, Box::new(Fake::new(DeviceBackend::VIRTUAL, &[])));
        let ids: Vec<DeviceBackend> = registry.specs().iter().map(|spec| spec.backend).collect();
        assert_eq!(ids, [DeviceBackend::new("one"), DeviceBackend::VIRTUAL]);
        assert_eq!(
            registry.spec(DeviceBackend::VIRTUAL),
            Some(BackendSpec::bare(DeviceBackend::VIRTUAL))
        );
        assert_eq!(registry.spec(DeviceBackend::new("absent")), None);
    }

    #[test]
    fn usb_names_come_from_the_winning_driver() {
        let mut registry = DeviceRegistry::new();
        registry.register(25, Box::new(Specced(usb_spec("builtin", "Built-in name"))));
        registry.register(27, Box::new(Specced(usb_spec("plugin", "Plugin name"))));
        let names: Vec<String> = registry
            .usb_identities()
            .into_iter()
            .map(|identity| identity.name)
            .collect();
        assert_eq!(names, ["Plugin name", "Built-in name"]);
    }
}
