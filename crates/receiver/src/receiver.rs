use std::sync::Arc;

use serde_json::Value;
use tokio::sync::broadcast;

use sdrmm_engine::{Engine, SpectrumSnapshot};
use sdrmm_wire::{
    Capabilities, ChannelBand, ChannelParams, ChannelSettings, DeviceInfo, DeviceSet,
    DeviceSettings, GainValue, SettingField, Squelch,
};

use crate::{Error, Speaker, journal::Decodes, modes};

const STREAM: u32 = 0;
/// The node name the engine files this channel's face readouts under.
const NODE: &str = "receiver";

/// One radio, one channel on it, and the speaker that channel plays.
pub struct Receiver {
    engine: Arc<Engine>,
    device: DeviceInfo,
    ds: u32,
    ch: u32,
    channel: ChannelSettings,
    band: Option<ChannelBand>,
    speaker: Result<Speaker, String>,
}

impl Receiver {
    /// Opens `device` and listens on `frequency_hz` in `mode`, a type id from [`modes`].
    pub fn open(
        engine: &Arc<Engine>,
        device: &DeviceInfo,
        frequency_hz: f64,
        mode: &str,
        volume: f32,
    ) -> Result<Self, Error> {
        modes::descriptor(mode).ok_or_else(|| Error::UnknownMode(mode.to_owned()))?;
        let ds = engine.create_device_set(&device.id())?;
        let channel = ChannelSettings::new(frequency_hz, ChannelParams::bare(mode));
        let ch = match engine.add_channel_for(ds, STREAM, channel.clone(), Some(NODE)) {
            Ok(ch) => ch,
            Err(error) => {
                close(engine, ds);
                return Err(error.into());
            }
        };
        let speaker = engine
            .subscribe_pcm(ds, ch)
            .map_err(Error::from)
            .and_then(|pcm| Speaker::start(pcm, volume))
            .map_err(|error| error.to_string());
        if let Err(fault) = &speaker {
            tracing::error!(%fault, "no speaker");
        }
        let mut receiver = Self {
            engine: Arc::clone(engine),
            device: device.clone(),
            ds,
            ch,
            channel,
            band: None,
            speaker,
        };
        receiver.refresh();
        Ok(receiver)
    }

    /// The engine's device set and channel ids.
    #[must_use]
    pub const fn ids(&self) -> (u32, u32) {
        (self.ds, self.ch)
    }

    #[must_use]
    pub const fn device(&self) -> &DeviceInfo {
        &self.device
    }

    #[must_use]
    pub const fn frequency_hz(&self) -> f64 {
        self.channel.frequency_hz
    }

    pub fn tune(&mut self, frequency_hz: f64) -> Result<(), Error> {
        let mut next = self.channel.clone();
        next.frequency_hz = frequency_hz;
        self.apply(next)
    }

    #[must_use]
    pub fn mode(&self) -> &str {
        &self.channel.params.type_id
    }

    /// Switches decoder, moving to the decoder's own default frequency when it refuses this one.
    pub fn set_mode(&mut self, type_id: &str) -> Result<(), Error> {
        let descriptor =
            modes::descriptor(type_id).ok_or_else(|| Error::UnknownMode(type_id.to_owned()))?;
        let mut next = self.channel.clone();
        next.params = ChannelParams::bare(type_id);
        let refused = match self.apply(next.clone()) {
            Ok(()) => return Ok(()),
            Err(error) => error,
        };
        let Some(home) = descriptor.defaults.map(|defaults| defaults.frequency_hz) else {
            return Err(refused);
        };
        next.frequency_hz = home;
        self.apply(next).map_err(|_| refused)
    }

    /// The mode's settings form, as the decoder registry describes it.
    #[must_use]
    pub fn form(&self) -> Vec<SettingField> {
        modes::descriptor(self.mode()).map_or_else(Vec::new, |descriptor| descriptor.settings)
    }

    #[must_use]
    pub const fn settings(&self) -> &Value {
        &self.channel.params.settings
    }

    pub fn set(&mut self, key: &str, value: Value) -> Result<(), Error> {
        let mut next = self.channel.clone();
        let mut settings = next.params.wanted().clone();
        if let Value::Object(map) = &mut settings {
            map.insert(key.to_owned(), value);
        }
        next.params = ChannelParams::holding(next.params.type_id.clone(), settings);
        self.apply(next)
    }

    /// The squelch level, while one is set.
    #[must_use]
    pub const fn squelch_db(&self) -> Option<f32> {
        match self.channel.squelch {
            Squelch::Manual { level_db } => Some(level_db),
            Squelch::Off | Squelch::Auto { .. } => None,
        }
    }

    pub fn set_squelch(&mut self, level_db: Option<f32>) -> Result<(), Error> {
        let mut next = self.channel.clone();
        next.squelch = level_db.map_or(Squelch::Off, |level_db| Squelch::Manual { level_db });
        self.apply(next)
    }

    #[must_use]
    pub fn volume(&self) -> f32 {
        self.speaker.as_ref().map_or(0.0, Speaker::gain)
    }

    pub fn set_volume(&self, volume: f32) {
        if let Ok(speaker) = &self.speaker {
            speaker.set_gain(volume.clamp(0.0, 2.0));
        }
    }

    /// Why nothing plays, when the speaker could not start or the card stopped.
    #[must_use]
    pub fn speaker_fault(&self) -> Option<String> {
        match &self.speaker {
            Ok(speaker) => speaker.fault(),
            Err(fault) => Some(fault.clone()),
        }
    }

    /// The decoder's events, readouts and pictures from now on.
    #[must_use]
    pub fn decodes(&self) -> Decodes {
        Decodes::new(&self.engine, self.ds, self.ch, NODE)
    }

    /// The decoder's registry entry.
    #[must_use]
    pub fn descriptor(&self) -> Option<sdrmm_wire::ChannelDescriptor> {
        modes::descriptor(self.mode())
    }

    pub fn spectrum(&self) -> Result<broadcast::Receiver<SpectrumSnapshot>, Error> {
        Ok(self.engine.subscribe_spectrum(self.ds, STREAM)?)
    }

    /// The radio as the engine sees it now.
    #[must_use]
    pub fn radio(&self) -> Option<DeviceSet> {
        self.engine
            .snapshot()
            .device_sets
            .into_iter()
            .find(|set| set.id == self.ds)
    }

    #[must_use]
    pub fn capabilities(&self) -> Option<Capabilities> {
        self.engine.capabilities(self.ds)
    }

    /// Where the channel hears around its frequency, as offsets.
    #[must_use]
    pub const fn band(&self) -> Option<ChannelBand> {
        self.band
    }

    /// The level a meter shows: the strongest bin inside the channel's band.
    #[must_use]
    pub fn level_db(&self, snapshot: &SpectrumSnapshot) -> Option<f32> {
        let band = self.band?;
        let at = self.frequency_hz();
        crate::trace::peak_between(
            &snapshot.db,
            snapshot.center_hz,
            f64::from(snapshot.span_hz),
            at + band.low_hz,
            at + band.high_hz,
        )
    }

    pub fn set_sample_rate(&self, sample_rate: f64) -> Result<(), Error> {
        self.patch_radio(DeviceSettings {
            sample_rate: Some(sample_rate),
            ..DeviceSettings::default()
        })
    }

    pub fn set_gain(&self, stage: &str, value_db: f64) -> Result<(), Error> {
        self.patch_radio(DeviceSettings {
            gains: vec![GainValue {
                stage: stage.to_owned(),
                value_db,
            }],
            ..DeviceSettings::default()
        })
    }

    fn patch_radio(&self, delta: DeviceSettings) -> Result<(), Error> {
        Ok(self.engine.patch_device(self.ds, delta)?)
    }

    fn apply(&mut self, next: ChannelSettings) -> Result<(), Error> {
        self.engine.patch_channel(self.ds, self.ch, next.clone())?;
        self.channel = next;
        self.refresh();
        Ok(())
    }

    /// Takes the settings as the decoder shaped them, so a form shows its defaults.
    fn refresh(&mut self) {
        let shaped = self.radio().and_then(|radio| {
            radio
                .channels
                .into_iter()
                .find(|channel| channel.id == self.ch)
        });
        if let Some(info) = shaped {
            self.channel = info.settings;
            self.band = info.band;
        }
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        close(&self.engine, self.ds);
        if let Ok(speaker) = std::mem::replace(&mut self.speaker, Err(String::new())) {
            speaker.join();
        }
    }
}

fn close(engine: &Engine, ds: u32) {
    if let Err(error) = engine.remove_device_set(ds) {
        tracing::error!(ds, %error, "the radio did not close");
    }
}
