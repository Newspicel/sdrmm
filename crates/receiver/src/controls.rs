use serde_json::Value;

use sdrmm_wire::{Control as FormControl, SettingField};

use crate::{Error, Receiver, form, modes};

/// The squelch level that means off: the bottom of its slider.
pub const SQUELCH_OFF_DB: f32 = -130.0;
const SQUELCH_TOP_DB: f32 = 0.0;
const VOLUME_TOP: f32 = 1.0;

/// What a control sets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControlId {
    Family,
    Mode,
    Setting(String),
    Squelch,
    Gain(String),
    SampleRate,
    Volume,
}

/// One option of a dropdown.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub value: Value,
    pub label: String,
}

/// How a control reads: on/off and choices are dropdowns, numbers are fields, levels are
/// sliders.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Choice {
        options: Vec<Choice>,
        selected: Option<usize>,
    },
    Number {
        value: Option<f64>,
        min: Option<f64>,
        max: Option<f64>,
        step: f64,
        unit: String,
        scale: f64,
    },
    Level {
        value: f32,
        min: f32,
        max: f32,
        text: String,
    },
}

/// One setting on a face.
#[derive(Clone, Debug, PartialEq)]
pub struct Control {
    pub id: ControlId,
    pub label: String,
    pub kind: Kind,
}

impl Control {
    /// What the control shows.
    #[must_use]
    pub fn text(&self) -> String {
        match &self.kind {
            Kind::Choice { options, selected } => selected
                .and_then(|at| options.get(at))
                .map_or_else(|| "-".to_owned(), |choice| choice.label.clone()),
            Kind::Number {
                value, unit, scale, ..
            } => value.map_or_else(
                || "-".to_owned(),
                |value| {
                    format!("{} {unit}", trimmed(value / scale))
                        .trim_end()
                        .to_owned()
                },
            ),
            Kind::Level { text, .. } => text.clone(),
        }
    }

    /// The value `steps` away: the next option, a number step, or a slider twentieth.
    #[must_use]
    pub fn stepped(&self, steps: i32) -> Option<Value> {
        match &self.kind {
            Kind::Choice { options, selected } => {
                let len = i32::try_from(options.len()).ok().filter(|len| *len > 0)?;
                let at = selected.and_then(|at| i32::try_from(at).ok()).unwrap_or(0);
                let next = usize::try_from((at + steps).rem_euclid(len)).ok()?;
                Some(options[next].value.clone())
            }
            Kind::Number {
                value,
                min,
                max,
                step,
                ..
            } => {
                let next = step.mul_add(f64::from(steps), value.or(*min).unwrap_or(0.0));
                let next = max.map_or(next, |max| next.min(max));
                Some(Value::from(min.map_or(next, |min| next.max(min))))
            }
            Kind::Level {
                value, min, max, ..
            } => {
                let next = ((max - min) / 20.0).mul_add(steps as f32, *value);
                Some(Value::from(f64::from(next.clamp(*min, *max))))
            }
        }
    }
}

impl Receiver {
    /// Every control this receiver shows, the mode's own from the decoder registry.
    #[must_use]
    pub fn controls(&self) -> Vec<Control> {
        let mut controls = vec![self.family_control(), self.mode_control()];
        let form = self.form();
        controls.extend(
            form::compact(&form, self.settings())
                .into_iter()
                .map(|field| setting_control(field, self.settings())),
        );
        controls.push(self.squelch_control());
        controls.extend(self.radio_controls());
        controls.push(self.volume_control());
        controls
    }

    /// Sets what `id` controls to `value`.
    pub fn set_control(&mut self, id: &ControlId, value: Value) -> Result<(), Error> {
        let number = || value.as_f64().ok_or(Error::NotANumber);
        match id {
            ControlId::Family => {
                let family = value.as_str().unwrap_or_default();
                let first = modes::in_family(family)
                    .into_iter()
                    .next()
                    .ok_or_else(|| Error::UnknownMode(family.to_owned()))?;
                self.set_mode(&first.type_id)
            }
            ControlId::Mode => {
                let mode = value
                    .as_str()
                    .ok_or_else(|| Error::UnknownMode(value.to_string()))?;
                self.set_mode(mode)
            }
            ControlId::Setting(key) => self.set(key, value),
            ControlId::Squelch => {
                let level = number()? as f32;
                self.set_squelch((level > SQUELCH_OFF_DB).then_some(level))
            }
            ControlId::Gain(stage) => self.set_gain(stage, number()?),
            ControlId::SampleRate => self.set_sample_rate(number()?),
            ControlId::Volume => {
                self.set_volume(number()? as f32);
                Ok(())
            }
        }
    }

    fn family(&self) -> String {
        modes::descriptor(self.mode())
            .map_or_else(String::new, |descriptor| descriptor.family.title())
    }

    fn family_control(&self) -> Control {
        let all = modes::families();
        let current = self.family();
        Control {
            id: ControlId::Family,
            label: "Group".to_owned(),
            kind: Kind::Choice {
                selected: all.iter().position(|family| *family == current),
                options: all
                    .into_iter()
                    .map(|family| Choice {
                        value: Value::from(family.clone()),
                        label: family,
                    })
                    .collect(),
            },
        }
    }

    fn mode_control(&self) -> Control {
        let all = modes::in_family(&self.family());
        Control {
            id: ControlId::Mode,
            label: "Decoder".to_owned(),
            kind: Kind::Choice {
                selected: all.iter().position(|mode| mode.type_id == self.mode()),
                options: all
                    .into_iter()
                    .map(|mode| Choice {
                        value: Value::from(mode.type_id),
                        label: mode.name,
                    })
                    .collect(),
            },
        }
    }

    fn squelch_control(&self) -> Control {
        let level = self.squelch_db().unwrap_or(SQUELCH_OFF_DB);
        Control {
            id: ControlId::Squelch,
            label: "Squelch".to_owned(),
            kind: Kind::Level {
                value: level,
                min: SQUELCH_OFF_DB,
                max: SQUELCH_TOP_DB,
                text: self
                    .squelch_db()
                    .map_or_else(|| "off".to_owned(), |level| format!("{level:.0} dB")),
            },
        }
    }

    fn volume_control(&self) -> Control {
        let volume = self.volume();
        Control {
            id: ControlId::Volume,
            label: "Volume".to_owned(),
            kind: Kind::Level {
                value: volume,
                min: 0.0,
                max: VOLUME_TOP,
                text: format!("{:.0}%", volume * 100.0),
            },
        }
    }

    fn radio_controls(&self) -> Vec<Control> {
        let (Some(radio), Some(caps)) = (self.radio(), self.capabilities()) else {
            return Vec::new();
        };
        let mut controls: Vec<Control> = caps
            .gains
            .iter()
            .map(|stage| {
                let value = radio
                    .settings
                    .gains
                    .iter()
                    .find(|gain| gain.stage == stage.name)
                    .map_or(stage.range.min, |gain| gain.value_db)
                    as f32;
                Control {
                    id: ControlId::Gain(stage.name.clone()),
                    label: stage.name.clone(),
                    kind: Kind::Level {
                        value,
                        min: stage.range.min as f32,
                        max: stage.range.max as f32,
                        text: format!("{value:.1} dB"),
                    },
                }
            })
            .collect();
        if !caps.sample_rates.is_empty() {
            let current = radio.settings.sample_rate;
            controls.push(Control {
                id: ControlId::SampleRate,
                label: "Rate".to_owned(),
                kind: Kind::Choice {
                    selected: caps
                        .sample_rates
                        .iter()
                        .position(|rate| Some(*rate) == current),
                    options: caps
                        .sample_rates
                        .iter()
                        .map(|rate| Choice {
                            value: Value::from(*rate),
                            label: format!("{} MS/s", trimmed(rate / 1e6)),
                        })
                        .collect(),
                },
            });
        }
        controls
    }
}

fn setting_control(field: &SettingField, settings: &Value) -> Control {
    let value = form::value_of(field, settings);
    let kind = match &field.control {
        FormControl::Choice { options } => Kind::Choice {
            selected: options.iter().position(|option| option.value == value),
            options: options
                .iter()
                .map(|option| Choice {
                    value: option.value.clone(),
                    label: option.label.clone(),
                })
                .collect(),
        },
        FormControl::Number(spec) => Kind::Number {
            value: value.as_f64(),
            min: spec.min,
            max: spec.max,
            step: spec.step.unwrap_or(1.0),
            unit: spec.unit.clone().unwrap_or_default(),
            scale: spec.scale.unwrap_or(1.0),
        },
        _ => {
            let on = value.as_bool().unwrap_or(false);
            Kind::Choice {
                selected: Some(usize::from(on)),
                options: vec![
                    Choice {
                        value: Value::Bool(false),
                        label: "off".to_owned(),
                    },
                    Choice {
                        value: Value::Bool(true),
                        label: "on".to_owned(),
                    },
                ],
            }
        }
    };
    Control {
        id: ControlId::Setting(field.key.clone()),
        label: field.label.clone(),
        kind,
    }
}

fn trimmed(number: f64) -> String {
    let text = format!("{number:.3}");
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn level(value: f32) -> Control {
        Control {
            id: ControlId::Volume,
            label: "Volume".to_owned(),
            kind: Kind::Level {
                value,
                min: 0.0,
                max: 1.0,
                text: String::new(),
            },
        }
    }

    #[test]
    fn levels_step_by_twentieths_within_limits() {
        assert_eq!(
            level(0.5).stepped(1),
            Some(Value::from(f64::from(0.55_f32)))
        );
        assert_eq!(level(0.98).stepped(1), Some(Value::from(1.0)));
        assert_eq!(level(0.0).stepped(-1), Some(Value::from(0.0)));
    }

    #[test]
    fn numbers_show_scaled() {
        let width = Control {
            id: ControlId::Setting("bandwidth_hz".to_owned()),
            label: "Bandwidth".to_owned(),
            kind: Kind::Number {
                value: Some(12_500.0),
                min: Some(1_000.0),
                max: None,
                step: 500.0,
                unit: "kHz".to_owned(),
                scale: 1_000.0,
            },
        };
        assert_eq!(width.text(), "12.5 kHz");
        assert_eq!(width.stepped(-30), Some(Value::from(1_000.0)));
    }
}
