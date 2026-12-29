//! One receiver on the sdrmm engine: a radio, a channel tuned on it, and the speaker it plays.
//! The lite apps draw it; nothing here knows a screen.

pub mod controls;
mod error;
pub mod form;
pub mod freq;
pub mod journal;
pub mod modes;
pub mod palette;
mod receiver;
mod speaker;
pub mod trace;

use std::sync::Arc;

pub use controls::{Choice, Control, ControlId, Kind};
pub use error::Error;
pub use journal::{Decodes, Entry, Journal, Picture};
pub use receiver::Receiver;
pub use sdrmm_engine::{Engine, SpectrumSnapshot};
pub use sdrmm_wire::{Capabilities, DeviceInfo, GainStage, SettingField};
pub use speaker::Speaker;

/// Where the engine finds radios.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Radios {
    /// Every compiled-in driver.
    Hardware,
    /// The synthetic bench radios, for a demo or a measurement without hardware.
    Demo,
}

/// The engine with every built-in decoder installed.
#[must_use]
pub fn start_engine(radios: Radios) -> Arc<Engine> {
    sdrmm_channels::builtin::install();
    sdrmm_array::builtin::install();
    let registry = match radios {
        Radios::Hardware => {
            sdrmm_engine::registry(None, 1.0, sdrmm_engine::DevicePlugins::default(), None)
        }
        Radios::Demo => demo_registry(),
    };
    Engine::with_registry(registry, None)
}

/// The radio named `wanted`, or else the first real one, or else the first at all.
pub fn pick_device(engine: &Arc<Engine>, wanted: Option<&str>) -> Result<DeviceInfo, Error> {
    let found = engine.probe_devices();
    let pick = match wanted {
        Some(id) => found.iter().find(|device| device.id() == id),
        None => found
            .iter()
            .find(|device| device.driver != sdrmm_wire::DeviceBackend::VIRTUAL)
            .or_else(|| found.iter().find(|device| single_stream(device)))
            .or_else(|| found.first()),
    };
    pick.cloned()
        .ok_or_else(|| Error::NoRadio(wanted.map(str::to_owned)))
}

/// A plain receiver: one stream in, nothing out.
fn single_stream(device: &DeviceInfo) -> bool {
    device
        .profile
        .as_ref()
        .is_some_and(|profile| profile.rx_streams == 1 && profile.tx_streams == 0)
}

fn demo_registry() -> sdrmm_device::DeviceRegistry {
    const PRIORITY: u8 = 10;
    let mut registry = sdrmm_device::DeviceRegistry::new();
    registry.register(
        PRIORITY,
        Box::new(sdrmm_device_virtual::VirtualDriver::new()),
    );
    registry
}
