use std::{
    sync::{Arc, Mutex},
    time::Instant,
};

use sdrmm_device::{DeviceError, Direction, DuplexState, lock};
use sdrmm_wire::DeviceSettings;

use crate::{
    apply::{self, Write},
    chip,
    iio::Client,
    lo::{Lo, Synths},
};

struct Held {
    synths: Synths,
    toned: bool,
}

/// The synthesizers of one radio, shared by the device and its transmit stream so whichever
/// stops needing the transmitter last puts it to sleep.
pub(crate) struct Oscillators {
    client: Arc<Client>,
    phy: String,
    duplex: Arc<Mutex<DuplexState>>,
    held: Mutex<Held>,
    celsius: Mutex<Option<f64>>,
}

impl Oscillators {
    pub(crate) fn new(
        client: Arc<Client>,
        phy: String,
        duplex: Arc<Mutex<DuplexState>>,
        synths: Synths,
    ) -> Self {
        Self {
            client,
            phy,
            duplex,
            held: Mutex::new(Held {
                synths,
                toned: false,
            }),
            celsius: Mutex::new(None),
        }
    }

    /// Carries out `planned` with the transmitter awake if a tone or a stream needs it.
    pub(crate) fn execute(&self, planned: Vec<Write>, toned: bool) -> Result<(), DeviceError> {
        let mut held = lock(&self.held);
        let tx_wanted = toned || lock(&self.duplex).is_active(Direction::Tx);
        self.run(&mut held.synths, planned, tx_wanted)?;
        held.toned = toned;
        Ok(())
    }

    /// Gives the transmit claim back. The synthesizer is put to sleep before the claim is free,
    /// so a stream that starts next always finds it settled.
    pub(crate) fn release_tx(&self) {
        let mut held = lock(&self.held);
        let toned = held.toned;
        if let Err(e) = self.run(&mut held.synths, Vec::new(), toned) {
            tracing::warn!("the transmit synthesizer may still run: {e}");
        }
        lock(&self.duplex).release(Direction::Tx);
    }

    /// Takes the transmitter off the air for good: `silence` first, then the synthesizer. A link
    /// that broke on the first is not waited for again.
    pub(crate) fn shut_down(&self, silence: &[Write]) {
        let mut held = lock(&self.held);
        held.toned = false;
        if let Err(e) = apply::execute(&self.client, &self.phy, silence) {
            tracing::warn!("a test tone may still be on the air: {e}");
            if self.client.is_broken() {
                return;
            }
        }
        if let Err(e) = self.run(&mut held.synths, Vec::new(), false) {
            tracing::warn!("the transmit synthesizer may still run: {e}");
        }
    }

    pub(crate) fn follow(&self, delta: &DeviceSettings) {
        let mut held = lock(&self.held);
        if delta.ppm.is_some() {
            held.synths.forget();
        }
        follow_external(&mut held.synths, delta);
    }

    pub(crate) fn set_toned(&self, toned: bool) {
        lock(&self.held).toned = toned;
    }

    pub(crate) fn set_celsius(&self, celsius: f64) {
        *lock(&self.celsius) = Some(celsius);
    }

    pub(crate) fn rx_hz(&self) -> Option<u64> {
        lock(&self.held).synths.rx_hz()
    }

    fn run(
        &self,
        synths: &mut Synths,
        planned: Vec<Write>,
        tx_wanted: bool,
    ) -> Result<(), DeviceError> {
        let now = Instant::now();
        let celsius = *lock(&self.celsius);
        let resolved = synths.resolve(planned, tx_wanted, now, celsius);
        match apply::execute(&self.client, &self.phy, &resolved.writes) {
            Ok(()) => {
                synths.commit(&resolved, now, celsius);
                Ok(())
            }
            Err(e) => {
                synths.failed(&resolved);
                Err(e)
            }
        }
    }
}

pub(crate) fn follow_external(synths: &mut Synths, settings: &DeviceSettings) {
    for extra in &settings.extra {
        let lo = match extra.name.as_str() {
            chip::RX_LO_EXTERNAL => Lo::Rx,
            chip::TX_LO_EXTERNAL => Lo::Tx,
            _ => continue,
        };
        if let Some(external) = extra.value.as_bool() {
            synths.set_external(lo, external);
        }
    }
}
