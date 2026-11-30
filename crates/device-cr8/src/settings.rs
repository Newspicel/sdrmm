use std::ffi::c_int;

use sdrmm_device::DeviceError;
use sdrmm_wire::{Capabilities, DeviceSettings, GainKind, GainStage, GainValue, any_range_holds};

use crate::{
    api::{Cr8Api, DevHandle},
    caps, ffi,
};

/// One call the library has to be told to make, worked out before any of them are made so a
/// settings table that is wrong in its last field changes nothing at all.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Tune { channels: c_int, freq_hz: f64 },
    Lna { channels: c_int, gain: i32 },
    Mixer { channels: c_int, gain: i32 },
    Vga { channels: c_int, gain: i32 },
    Clock(c_int),
}

impl Step {
    pub fn run(self, api: &dyn Cr8Api, dev: DevHandle) -> Result<(), DeviceError> {
        match self {
            Self::Tune { channels, freq_hz } => api.set_freq(dev, channels, freq_hz, true),
            Self::Lna { channels, gain } => api.set_lna_gain(dev, channels, gain),
            Self::Mixer { channels, gain } => api.set_mixer_gain(dev, channels, gain),
            Self::Vga { channels, gain } => api.set_vga_gain(dev, channels, gain),
            Self::Clock(clock) => api.set_clock(dev, clock),
        }
    }
}

fn snapped(stage: &GainStage, value: f64) -> i32 {
    stage.snap(value).round() as i32
}

fn gain_steps(
    channels: c_int,
    gains: &[GainValue],
    stages: &[GainStage],
) -> Result<Vec<Step>, DeviceError> {
    let mut steps = Vec::new();
    for wanted in gains {
        let stage = stages
            .iter()
            .find(|stage| stage.name == wanted.stage)
            .ok_or_else(|| {
                DeviceError::Unsupported(format!("the CR-8 has no {} gain stage", wanted.stage))
            })?;
        let gain = snapped(stage, wanted.value_db);
        steps.push(match stage.kind {
            GainKind::Lna => Step::Lna { channels, gain },
            GainKind::Mixer => Step::Mixer { channels, gain },
            GainKind::Vga => Step::Vga { channels, gain },
            _ => {
                return Err(DeviceError::Unsupported(format!(
                    "the CR-8 has no {} gain stage",
                    wanted.stage
                )));
            }
        });
    }
    Ok(steps)
}

fn tune_step(freq_hz: f64, capabilities: &Capabilities) -> Result<Step, DeviceError> {
    if !freq_hz.is_finite() || !any_range_holds(&capabilities.freq_ranges, freq_hz) {
        return Err(DeviceError::Unsupported(format!(
            "the CR-8 tunes {} to {} MHz, not {} MHz",
            caps::MIN_FREQ_HZ / 1e6,
            caps::MAX_FREQ_HZ / 1e6,
            freq_hz / 1e6
        )));
    }
    Ok(Step::Tune {
        channels: ffi::CHAN_ALL,
        freq_hz,
    })
}

fn clock_step(
    settings: &DeviceSettings,
    capabilities: &Capabilities,
) -> Result<Vec<Step>, DeviceError> {
    let mut steps = Vec::new();
    for extra in &settings.extra {
        let declared = capabilities
            .extra
            .iter()
            .any(|setting| setting.name() == extra.name);
        if !declared || extra.name != caps::CLOCK_SETTING {
            return Err(DeviceError::Unsupported(format!(
                "the CR-8 has no {} setting",
                extra.name
            )));
        }
        steps.push(match extra.value.as_str() {
            Some(caps::CLOCK_INTERNAL) => Step::Clock(ffi::CLOCK_INTERNAL),
            Some(caps::CLOCK_EXTERNAL) => Step::Clock(ffi::CLOCK_EXTERNAL),
            other => {
                return Err(DeviceError::Unsupported(format!(
                    "clock source {}",
                    other.unwrap_or("(not a name)")
                )));
            }
        });
    }
    Ok(steps)
}

fn refuse_what_the_radio_lacks(settings: &DeviceSettings) -> Result<(), DeviceError> {
    let lacking = if settings.bandwidth.is_some() {
        Some("a selectable filter")
    } else if settings.agc.is_some() {
        Some("automatic gain")
    } else if settings.bias_tee.is_some() {
        Some("a bias tee")
    } else if settings.ppm.is_some() {
        Some("ppm correction")
    } else if settings.antenna.is_some() {
        Some("antenna choice")
    } else if settings
        .streams
        .iter()
        .any(|stream| stream.tuning.is_some())
    {
        Some("tuning per channel")
    } else {
        None
    };
    match lacking {
        Some(what) => Err(DeviceError::Unsupported(format!("the CR-8 has no {what}"))),
        None => Ok(()),
    }
}

/// What a settings table means for a CR-8, in the order it has to be done.
///
/// Every channel is tuned in one coherent call: eight receivers on one frequency is what the
/// radio is for, and tuning them apart would throw away the phase alignment the library just did.
pub fn plan(
    settings: &DeviceSettings,
    current: &DeviceSettings,
    capabilities: &Capabilities,
) -> Result<Vec<Step>, DeviceError> {
    refuse_what_the_radio_lacks(settings)?;
    let mut steps = clock_step(settings, capabilities)?;
    if let Some(rate) = settings.sample_rate
        && (rate - ffi::SAMPLE_RATE_HZ).abs() > 1.0
    {
        return Err(DeviceError::Unsupported(format!(
            "the CR-8 runs at {} MS/s and nothing else, not {} MS/s",
            ffi::SAMPLE_RATE_HZ / 1e6,
            rate / 1e6
        )));
    }
    if let Some(freq_hz) = settings.center_hz.or(current.center_hz)
        && settings.center_hz.is_some()
    {
        steps.push(tune_step(freq_hz, capabilities)?);
    }
    steps.extend(gain_steps(
        ffi::CHAN_ALL,
        &settings.gains,
        &capabilities.gains,
    )?);
    for stream in &settings.streams {
        let channels = crate::channel_mask(stream.stream as usize);
        if channels == 0 {
            return Err(DeviceError::Unsupported(format!(
                "the CR-8 has {} channels, not stream {}",
                ffi::CHANNEL_COUNT,
                stream.stream
            )));
        }
        steps.extend(gain_steps(channels, &stream.gains, &capabilities.gains)?);
    }
    Ok(steps)
}

/// What the radio holds once a plan has run: each gain as its stage took it, not as it was
/// asked for, so the settings never report a value the radio was not given.
#[must_use]
pub fn next(
    current: &DeviceSettings,
    delta: &DeviceSettings,
    capabilities: &Capabilities,
) -> DeviceSettings {
    let mut next = current.clone();
    next.merge_from(delta);
    next.sample_rate = Some(ffi::SAMPLE_RATE_HZ);
    snap_all(&mut next.gains, &capabilities.gains);
    for stream in &mut next.streams {
        snap_all(&mut stream.gains, &capabilities.gains);
    }
    next
}

fn snap_all(gains: &mut [GainValue], stages: &[GainStage]) {
    for gain in gains {
        if let Some(stage) = stages.iter().find(|stage| stage.name == gain.stage) {
            gain.value_db = f64::from(snapped(stage, gain.value_db));
        }
    }
}
