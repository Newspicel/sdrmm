//! Lines our decoded JSON up with xng's for an equivalence check.

use serde_json::Value;

/// The ACARS fields xng has no equivalent of, so an equivalence check compares what xng claims
/// to decode and leaves our own decodes to the tests that cover them.
#[must_use]
pub fn without_fields_xng_drops(mut value: Value) -> Value {
    if let Some(object) = value.as_object_mut() {
        for field in ["oooi", "position", "met"] {
            object.remove(field);
        }
    }
    drop_hex_damaged(&mut value);
    value
}

/// ARINC 622 notes damaged hex that xng reports in its own shape, so it never takes part in an
/// equivalence check.
pub fn drop_hex_damaged(value: &mut Value) {
    match value {
        Value::Object(object) => {
            object.remove("hex_damaged");
            for nested in object.values_mut() {
                drop_hex_damaged(nested);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(drop_hex_damaged),
        _ => {}
    }
}

/// xng folds the flat text fields of an ACARS block into its `core.app`, and reads a free-text
/// position in fewer places than ours. A position xng reports must be ours too; then both leave
/// the comparison, and an app left alone is unwrapped the way xng nests it.
#[must_use]
pub fn without_app_positions(mut ours: Value, mut theirs: Value) -> (Value, Value) {
    let ours_at = take_app_position(&mut ours);
    if let Some(at) = take_app_position(&mut theirs) {
        assert_eq!(ours_at, Some(at), "xng reads a position ours drops");
    }
    (ours, theirs)
}

fn take_app_position(block: &mut Value) -> Option<Value> {
    let core = block.get_mut("core")?.as_object_mut()?;
    let app = core.get_mut("app")?.as_object_mut()?;
    let at = app.remove("position")?;
    if app.is_empty() {
        core.remove("app");
    } else if app.len() == 1
        && let Some(nested @ Value::Object(_)) = app.remove("app")
    {
        core.insert("app".to_owned(), nested);
    }
    Some(at)
}
