use sdrmm_wire::{DeviceBackend, DeviceInfo};

pub const DRIVER_ID: DeviceBackend = DeviceBackend::new("signalhound");

/// The three analyser families, each behind an API library of its own.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Family {
    Bb,
    Sp,
    Sm,
}

impl Family {
    pub const ALL: [Self; 3] = [Self::Bb, Self::Sp, Self::Sm];

    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Bb => "bb",
            Self::Sp => "sp",
            Self::Sm => "sm",
        }
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Bb => "BB60",
            Self::Sp => "SP145",
            Self::Sm => "SM200",
        }
    }

    #[must_use]
    pub const fn library(self) -> &'static str {
        match self {
            Self::Bb => "bb_api",
            Self::Sp => "sp_api",
            Self::Sm => "sm_api",
        }
    }

    #[must_use]
    pub const fn slot(self) -> usize {
        match self {
            Self::Bb => 0,
            Self::Sp => 1,
            Self::Sm => 2,
        }
    }
}

/// One analyser an API lists.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Found {
    pub family: Family,
    pub serial: i32,
    pub model: String,
}

impl Found {
    #[must_use]
    pub fn key(&self) -> String {
        format!("{}-{}", self.family.tag(), self.serial)
    }

    #[must_use]
    pub fn describe(&self) -> DeviceInfo {
        info(self.key(), &self.model, self.serial)
    }
}

fn info(key: String, model: &str, serial: i32) -> DeviceInfo {
    DeviceInfo {
        driver: DRIVER_ID,
        key,
        label: format!("Signal Hound {model} {serial}"),
        serial: Some(serial.to_string()),
        profile: None,
    }
}

/// One signal generator the VSG API lists.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Source {
    pub serial: i32,
    pub model: String,
}

impl Source {
    #[must_use]
    pub fn key(&self) -> String {
        format!("vsg-{}", self.serial)
    }

    #[must_use]
    pub fn describe(&self) -> DeviceInfo {
        info(self.key(), &self.model, self.serial)
    }
}

/// Where the analyser takes its 10 MHz reference from.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Reference {
    #[default]
    Internal,
    External,
}

impl Reference {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Internal => "internal",
            Self::External => "external",
        }
    }

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Internal => "Internal",
            Self::External => "External 10 MHz",
        }
    }

    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        [Self::Internal, Self::External]
            .into_iter()
            .find(|reference| reference.name() == name)
    }
}

/// Everything an IQ stream is started with. The APIs take a setting only at the next start.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Setup {
    pub center_hz: f64,
    /// The rate is the family's top rate halved this many times.
    pub halvings: u32,
    pub level_dbm: f64,
    pub reference: Reference,
}

/// One block of the IQ stream, already copied into the caller's buffer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Chunk {
    pub pairs: usize,
    pub lost: bool,
    pub overdriven: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_found_analyser_is_keyed_by_family_and_serial() {
        let found = Found {
            family: Family::Bb,
            serial: 23_275_015,
            model: "BB60D".to_string(),
        };
        let info = found.describe();
        assert_eq!(info.key, "bb-23275015");
        assert_eq!(info.label, "Signal Hound BB60D 23275015");
        assert_eq!(info.serial.as_deref(), Some("23275015"));
    }

    #[test]
    fn a_generator_is_keyed_apart_from_the_analysers() {
        let source = Source {
            serial: 23_041_283,
            model: "VSG60A".to_string(),
        };
        let info = source.describe();
        assert_eq!(info.key, "vsg-23041283");
        assert_eq!(info.label, "Signal Hound VSG60A 23041283");
    }

    #[test]
    fn a_reference_is_found_again_by_its_name() {
        for reference in [Reference::Internal, Reference::External] {
            assert_eq!(Reference::named(reference.name()), Some(reference));
        }
        assert_eq!(Reference::named("gnss"), None);
    }
}
