use serde_json::Value;

use sdrmm_wire::{Control, SettingField};

/// The fields a compact face shows: choices, numbers and on/off settings out of any fold,
/// whose conditions hold for `settings`.
#[must_use]
pub fn compact<'a>(form: &'a [SettingField], settings: &Value) -> Vec<&'a SettingField> {
    form.iter()
        .filter(|field| field.section.is_none())
        .filter(|field| {
            matches!(
                field.control,
                Control::Choice { .. } | Control::Number(_) | Control::Toggle
            )
        })
        .filter(|field| shown(field, settings))
        .collect()
}

fn shown(field: &SettingField, settings: &Value) -> bool {
    field.when.iter().all(|condition| {
        let value = settings.get(&condition.key).unwrap_or(&Value::Null);
        if condition.any_of.is_empty() {
            !value.is_null()
        } else {
            condition.any_of.contains(value)
        }
    })
}

/// What `field` holds in `settings`, or what it shows while unset.
#[must_use]
pub fn value_of(field: &SettingField, settings: &Value) -> Value {
    settings
        .get(&field.key)
        .filter(|value| !value.is_null())
        .or(field.fallback.as_ref())
        .cloned()
        .unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use sdrmm_wire::{NumberSpec, ParamOption};

    use super::*;

    fn field(key: &str, control: &Control) -> SettingField {
        serde_json::from_value(serde_json::json!({
            "key": key, "label": key, "control": control,
        }))
        .unwrap()
    }

    fn choice() -> SettingField {
        let option = |value: &str| ParamOption {
            value: Value::from(value),
            label: value.to_uppercase(),
            title: None,
            status: None,
        };
        field(
            "side",
            &Control::Choice {
                options: vec![option("usb"), option("lsb")],
            },
        )
    }

    fn number() -> SettingField {
        field(
            "bandwidth_hz",
            &Control::Number(NumberSpec {
                min: Some(1_000.0),
                max: Some(20_000.0),
                step: Some(500.0),
                unit: Some("kHz".to_owned()),
                scale: Some(1_000.0),
                ..NumberSpec::default()
            }),
        )
    }

    #[test]
    fn unset_fields_show_their_fallback() {
        let mut width = number();
        width.fallback = Some(Value::from(12_500.0));
        assert_eq!(
            value_of(&width, &serde_json::json!({})),
            Value::from(12_500.0)
        );
        assert_eq!(
            value_of(&width, &serde_json::json!({"bandwidth_hz": 6_000.0})),
            Value::from(6_000.0)
        );
    }

    #[test]
    fn hidden_fields_stay_out() {
        let mut gated = number();
        gated.when = vec![sdrmm_wire::Condition {
            key: "side".to_owned(),
            any_of: vec![Value::from("usb")],
        }];
        let form = [choice(), gated];
        assert_eq!(compact(&form, &serde_json::json!({"side": "lsb"})).len(), 1);
        assert_eq!(compact(&form, &serde_json::json!({"side": "usb"})).len(), 2);
    }
}
