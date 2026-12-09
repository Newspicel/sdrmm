use sdrmm_device::{DeviceError, check_stream_settings};
use sdrmm_wire::{Capabilities, DeviceSettings, ExtraSetting, ExtraValue, any_range_holds};

use crate::{
    caps::{GAIN, INPUT, REFERENCE, device_level, halvings_for, level_for_gain},
    model::{Family, Reference, Setup},
};

/// Refuses what the analyser cannot take before anything reaches it.
pub fn validate(
    delta: &DeviceSettings,
    caps: &Capabilities,
    family: Family,
) -> Result<(), DeviceError> {
    if let Some(rate) = delta.sample_rate
        && halvings_for(family, rate).is_none()
    {
        return Err(DeviceError::Unsupported(format!(
            "sample_rate {rate} is not one of the IQ stream's rates"
        )));
    }
    validate_shared(delta, caps)
}

/// `delta` with its gain held to the range the analyser has, so a patch saved under a wider
/// one still applies.
#[must_use]
pub fn within(delta: &DeviceSettings, caps: &Capabilities) -> DeviceSettings {
    let mut held = delta.clone();
    for gain in &mut held.gains {
        if let Some(stage) = caps.stage(&gain.stage) {
            gain.value_db = gain.value_db.clamp(stage.range.min, stage.range.max);
        }
    }
    held
}

/// What an analyser and a generator refuse alike: everything but the rate.
pub fn validate_shared(delta: &DeviceSettings, caps: &Capabilities) -> Result<(), DeviceError> {
    check_stream_settings(delta, caps)?;
    if let Some(hz) = delta.center_hz
        && !any_range_holds(&caps.freq_ranges, hz)
    {
        return Err(DeviceError::Unsupported(format!(
            "center_hz {hz} is outside the tuning range"
        )));
    }
    refuse_absent(delta)?;
    if let Some(antenna) = &delta.antenna
        && antenna != INPUT
    {
        return Err(DeviceError::Unsupported(format!("antenna {antenna}")));
    }
    for gain in &delta.gains {
        let stage = caps
            .stage(&gain.stage)
            .ok_or_else(|| DeviceError::Unsupported(format!("gain stage {}", gain.stage)))?;
        if !stage.range.holds(gain.value_db) {
            return Err(DeviceError::Unsupported(format!(
                "{} gain {} dB is outside {}..{} dB",
                gain.stage, gain.value_db, stage.range.min, stage.range.max
            )));
        }
    }
    for extra in &delta.extra {
        validate_extra(extra, caps)?;
    }
    Ok(())
}

fn validate_extra(extra: &ExtraValue, caps: &Capabilities) -> Result<(), DeviceError> {
    let Some(known) = caps.extra.iter().find(|known| known.name() == extra.name) else {
        return Err(DeviceError::Unsupported(format!(
            "{}: not a setting of this device",
            extra.name
        )));
    };
    let offered = match known {
        ExtraSetting::Enum { options, .. } => extra
            .value
            .as_str()
            .is_some_and(|value| options.iter().any(|option| option.value == value)),
        ExtraSetting::Bool { .. } | ExtraSetting::Range { .. } | ExtraSetting::String { .. } => {
            false
        }
    };
    if !offered {
        return Err(DeviceError::Unsupported(format!(
            "{}: {} is not offered",
            extra.name, extra.value
        )));
    }
    Ok(())
}

fn refuse_absent(delta: &DeviceSettings) -> Result<(), DeviceError> {
    let refused = if delta.bandwidth.is_some() {
        Some("bandwidth: the rate sets the filter")
    } else if delta.bias_tee == Some(true) {
        Some("bias_tee: the device has none")
    } else if delta.ppm.is_some() {
        Some("ppm: the device corrects its own clock")
    } else if delta.agc.as_ref().is_some_and(|agc| agc.on) {
        Some("agc: the device has none")
    } else {
        None
    };
    refused.map_or(Ok(()), |reason| {
        Err(DeviceError::Unsupported(reason.to_string()))
    })
}

/// What of `delta` differs from `current`, so a setting sent again does not restart the stream.
#[must_use]
pub fn changes(delta: &DeviceSettings, current: &DeviceSettings) -> DeviceSettings {
    let differs = |wanted: Option<f64>, held: Option<f64>| wanted.filter(|_| wanted != held);
    DeviceSettings {
        center_hz: differs(delta.center_hz, current.center_hz),
        sample_rate: differs(delta.sample_rate, current.sample_rate),
        gains: delta
            .gains
            .iter()
            .filter(|gain| current.gain(&gain.stage) != Some(gain.value_db))
            .cloned()
            .collect(),
        extra: delta
            .extra
            .iter()
            .filter(|extra| !current.extra.contains(extra))
            .cloned()
            .collect(),
        ..DeviceSettings::default()
    }
}

/// `setup` with what a validated `delta` carries written over it.
#[must_use]
pub fn merged(setup: Setup, delta: &DeviceSettings, family: Family) -> Setup {
    let reference = delta
        .extra
        .iter()
        .find(|extra| extra.name == REFERENCE)
        .and_then(|extra| extra.value.as_str())
        .and_then(Reference::named);
    Setup {
        center_hz: delta.center_hz.unwrap_or(setup.center_hz),
        halvings: delta
            .sample_rate
            .and_then(|rate| halvings_for(family, rate))
            .unwrap_or(setup.halvings),
        level_dbm: delta
            .gain(GAIN)
            .map_or(setup.level_dbm, |gain| device_level(level_for_gain(gain))),
        reference: reference.unwrap_or(setup.reference),
    }
}

#[cfg(test)]
mod tests {
    use sdrmm_wire::GainValue;

    use super::*;

    const HELD: Setup = Setup {
        center_hz: 100e6,
        halvings: 5,
        level_dbm: -20.0,
        reference: Reference::Internal,
    };

    fn current() -> DeviceSettings {
        DeviceSettings {
            center_hz: Some(100e6),
            sample_rate: Some(1.25e6),
            gains: vec![GainValue {
                stage: GAIN.to_string(),
                value_db: 20.0,
            }],
            ..DeviceSettings::default()
        }
    }

    #[test]
    fn only_what_moved_is_sent_again() {
        let current = current();
        assert_eq!(changes(&current, &current), DeviceSettings::default());
        let moved = changes(
            &DeviceSettings {
                center_hz: Some(101e6),
                ..current.clone()
            },
            &current,
        );
        assert_eq!(moved.center_hz, Some(101e6));
        assert_eq!(moved.sample_rate, None);
        assert!(moved.gains.is_empty());
    }

    #[test]
    fn a_delta_writes_only_its_own_fields_over_the_setup() {
        let delta = DeviceSettings {
            sample_rate: Some(10e6),
            gains: vec![GainValue {
                stage: GAIN.to_string(),
                value_db: 35.0,
            }],
            extra: vec![ExtraValue {
                name: REFERENCE.to_string(),
                value: "external".into(),
            }],
            ..DeviceSettings::default()
        };
        assert_eq!(
            merged(HELD, &delta, Family::Bb),
            Setup {
                center_hz: 100e6,
                halvings: 2,
                level_dbm: -35.0,
                reference: Reference::External,
            }
        );
        assert_eq!(merged(HELD, &DeviceSettings::default(), Family::Bb), HELD);
    }

    #[test]
    fn a_gain_past_the_range_is_held_to_its_end() {
        let caps = crate::caps::capabilities(&crate::model::Found {
            family: Family::Sp,
            serial: 1,
            model: "SP145".to_string(),
        });
        let stage = caps.gains[0].name.clone();
        let asked = |value_db| DeviceSettings {
            center_hz: Some(100e6),
            gains: vec![GainValue {
                stage: stage.clone(),
                value_db,
            }],
            ..DeviceSettings::default()
        };
        assert_eq!(within(&asked(40.0), &caps), asked(20.0));
        assert_eq!(within(&asked(-30.0), &caps), asked(-20.0));
        assert_eq!(within(&asked(7.0), &caps), asked(7.0));
    }

    #[test]
    fn a_gain_inside_a_level_step_leaves_the_setup_as_it_is() {
        let gain = |value_db| DeviceSettings {
            gains: vec![GainValue {
                stage: GAIN.to_string(),
                value_db,
            }],
            ..DeviceSettings::default()
        };
        assert_eq!(merged(HELD, &gain(23.0), Family::Bb), HELD);
        assert_eq!(merged(HELD, &gain(25.0), Family::Bb).level_dbm, -25.0);
    }
}
