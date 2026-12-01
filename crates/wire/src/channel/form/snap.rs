use serde_json::Value;

use super::{Control, SettingField, binds, lookup, same_value};
use crate::channel::ParamOption;

/// Moves every choice `check` would refuse onto one its field offers: the nearest for a number
/// among numbers, else what `defaults` holds at its key, the field's fallback or the first
/// option. A choice moved can show another field, so passes repeat until one moves nothing.
/// Answers the label of each field that moved, once.
pub(crate) fn snap_choices(
    settings: &mut Value,
    form: &[SettingField],
    defaults: Option<&Value>,
) -> Vec<String> {
    let mut moved: Vec<String> = Vec::new();
    for _ in form {
        let pass = snap_once(settings, form, defaults);
        if pass.is_empty() {
            break;
        }
        for label in pass {
            if !moved.iter().any(|held| held == label) {
                moved.push(label.to_owned());
            }
        }
    }
    moved
}

fn snap_once<'a>(
    settings: &mut Value,
    form: &'a [SettingField],
    defaults: Option<&Value>,
) -> Vec<&'a str> {
    let mut moved = Vec::new();
    for field in form {
        if !binds(field, settings) {
            continue;
        }
        let default = defaults.and_then(|defaults| lookup(defaults, &field.key));
        if let Some(value) = lookup_mut(settings, &field.key)
            && snap_field(field, value, default)
        {
            moved.push(field.label.as_str());
        }
    }
    moved
}

fn lookup_mut<'a>(settings: &'a mut Value, key: &str) -> Option<&'a mut Value> {
    key.split('.')
        .try_fold(settings, |value, part| value.get_mut(part))
}

fn snap_field(field: &SettingField, value: &mut Value, default: Option<&Value>) -> bool {
    match &field.control {
        Control::Choice { options } if !value.is_null() => {
            snap_choice(options, value, default.into_iter().chain(&field.fallback))
        }
        Control::List { item, .. } => {
            let mut moved = false;
            for entry in value.as_array_mut().into_iter().flatten() {
                moved |= !snap_choices(entry, item, None).is_empty();
            }
            moved
        }
        _ => false,
    }
}

fn snap_choice<'a>(
    options: &[ParamOption],
    value: &mut Value,
    mut defaults: impl Iterator<Item = &'a Value>,
) -> bool {
    let offered = |wanted: &Value| {
        options
            .iter()
            .find(|option| same_value(&option.value, wanted))
    };
    if offered(value).is_some() {
        return false;
    }
    let Some(option) = nearest(options, value)
        .or_else(|| defaults.find_map(offered))
        .or_else(|| options.first())
    else {
        return false;
    };
    *value = committed(&option.value);
    true
}

fn nearest<'a>(options: &'a [ParamOption], value: &Value) -> Option<&'a ParamOption> {
    let wanted = value.as_f64()?;
    options
        .iter()
        .filter_map(|option| Some((option, (option.value.as_f64()? - wanted).abs())))
        .min_by(|near, far| near.1.total_cmp(&far.1))
        .map(|(option, _)| option)
}

/// An option's value as a face commits it: a whole number without a fraction, so a setting
/// kept as an integer takes it.
fn committed(option: &Value) -> Value {
    match option.as_f64() {
        Some(number) if !option.is_i64() && !option.is_u64() && whole(number) => {
            Value::from(number as i64)
        }
        _ => option.clone(),
    }
}

fn whole(number: f64) -> bool {
    number.fract() == 0.0 && number.abs() < 9.0e15
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{super::check, *};

    fn widths() -> Control {
        Control::values(&[12_500.0, 25_000.0], |hz| format!("{hz} Hz"))
    }

    fn form() -> Vec<SettingField> {
        vec![
            SettingField::new(
                "mode",
                "Mode",
                Control::values(&["auto", "wide"], str::to_owned),
            ),
            SettingField::new("width", "BW", widths()).when("mode", ["wide"]),
            SettingField::new(
                "live",
                "Live",
                Control::live(Control::values(&[1, 2], |n| n.to_string())),
            ),
            SettingField::new(
                "keys",
                "Keys",
                Control::list(
                    vec![
                        SettingField::new(
                            "slot",
                            "Slot",
                            Control::values(&[1, 2], |n| n.to_string()),
                        )
                        .fallback(2),
                    ],
                    "",
                ),
            ),
        ]
    }

    fn snapped(mut settings: Value, defaults: &Value) -> (Value, Vec<String>) {
        let moved = snap_choices(&mut settings, &form(), Some(defaults));
        assert_eq!(check("probe", &settings, &form()), Ok(()));
        (settings, moved)
    }

    #[test]
    fn a_number_moves_to_the_nearest_option() {
        let defaults = json!({"mode": "wide", "width": 25_000.0});
        for (stored, nearest) in [(15_000.0, 12_500), (20_000.0, 25_000), (1.0e9, 25_000)] {
            let (settings, moved) = snapped(json!({"mode": "wide", "width": stored}), &defaults);
            assert_eq!(moved, ["BW"]);
            assert_eq!(settings, json!({"mode": "wide", "width": nearest}));
        }
    }

    #[test]
    fn what_is_no_number_moves_to_the_default_then_the_fallback_then_the_first_option() {
        let defaults = json!({"mode": "wide"});
        let stored =
            json!({"mode": "narrow", "width": "wide", "keys": [{"slot": "b"}, {"slot": "c"}]});
        let (settings, moved) = snapped(stored.clone(), &defaults);
        assert_eq!(moved, ["Mode", "BW", "Keys"], "each field once");
        assert_eq!(
            settings,
            json!({"mode": "wide", "width": 12_500, "keys": [{"slot": 2}, {"slot": 2}]})
        );
        let (settings, _) = snapped(stored, &json!({"mode": "gone"}));
        assert_eq!(settings["mode"], "auto");
    }

    #[test]
    fn an_offered_a_hidden_an_unset_and_a_live_choice_stay() {
        let defaults = json!({"mode": "auto"});
        for stored in [
            json!({"mode": "wide", "width": 12_500, "keys": [{"slot": 1}]}),
            json!({"mode": "auto", "width": 100_000}),
            json!({"mode": null, "live": 7}),
            json!({}),
        ] {
            let (settings, moved) = snapped(stored.clone(), &defaults);
            assert!(moved.is_empty(), "{stored}");
            assert_eq!(settings, stored);
        }
    }

    #[test]
    fn a_whole_option_is_written_without_a_fraction_and_any_other_as_it_is() {
        let form = vec![SettingField::new(
            "baud",
            "Baud",
            Control::values(&[45.45, 50.0], |baud| baud.to_string()),
        )];
        for (stored, written) in [(49.0, "50"), (46.0, "45.45")] {
            let mut settings = json!({"baud": stored});
            assert_eq!(snap_choices(&mut settings, &form, None), ["Baud"]);
            assert_eq!(settings["baud"].to_string(), written);
        }
    }
}
