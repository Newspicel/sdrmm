//! What an operator asked for, held beside the settings a decoder shaped it into.

use sdrmm_wire::ChannelParams;
use serde_json::{Map, Value};

use crate::{ChannelError, Decoder, registry};

/// `next` as `decoder` shapes it, for a host to hold: `settings` in effect, and `asked` wherever
/// the decoder changed one, so a later change shapes from what was asked.
///
/// `held` is what the host holds for the channel now. A `next` with no `asked` of its own, or
/// with the held one, is an edit of it: each setting it moved replaces what was asked, the rest
/// stay as asked. Any other `next` speaks for itself, shaped from its own `asked`. An `asked`
/// the decoder no longer takes is dropped.
pub fn reshape(
    decoder: &dyn Decoder,
    held: Option<&ChannelParams>,
    next: &ChannelParams,
) -> Result<ChannelParams, ChannelError> {
    let wanted = wanted(held, next);
    let shape = |settings: &Value| {
        decoder.normalize(&ChannelParams::holding(next.type_id(), settings.clone()))
    };
    let shaped = match shape(&wanted) {
        Ok(shaped) => shaped,
        Err(_) if !same(&wanted, &next.settings) => return shape(&next.settings),
        Err(error) => return Err(error),
    };
    let asked = (!wanted.is_null() && !states(&shaped.settings, &wanted)).then_some(wanted);
    Ok(ChannelParams { asked, ..shaped })
}

/// [`reshape`] by the decoder `next` names.
pub fn shaped(
    held: Option<&ChannelParams>,
    next: &ChannelParams,
) -> Result<ChannelParams, ChannelError> {
    reshape(registry().decoder(next.type_id())?.as_ref(), held, next)
}

fn wanted(held: Option<&ChannelParams>, next: &ChannelParams) -> Value {
    let edited = held.filter(|held| {
        held.type_id == next.type_id
            && next
                .asked
                .as_ref()
                .is_none_or(|asked| held.asked.as_ref() == Some(asked))
    });
    match edited {
        Some(held) => moved(held.wanted(), &held.settings, &next.settings),
        None => next.wanted().clone(),
    }
}

/// `asked` with every setting `next` moved off `shown` taking its value in `next`.
fn moved(asked: &Value, shown: &Value, next: &Value) -> Value {
    let (Value::Object(asked), Value::Object(shown), Value::Object(next)) = (asked, shown, next)
    else {
        return next.clone();
    };
    let mut wanted = asked.clone();
    for key in shown.keys().chain(next.keys()) {
        if same(slot(shown, key), slot(next, key)) {
            continue;
        }
        match next.get(key) {
            Some(value) => wanted.insert(key.clone(), value.clone()),
            None => wanted.remove(key),
        };
    }
    Value::Object(wanted)
}

fn slot<'a>(held: &'a Map<String, Value>, key: &str) -> &'a Value {
    held.get(key).unwrap_or(&Value::Null)
}

fn same(a: &Value, b: &Value) -> bool {
    states(a, b) && states(b, a)
}

/// Whether `held` holds every value `stated` states: a number by its value whatever its JSON
/// form, and a key left out as null.
fn states(held: &Value, stated: &Value) -> bool {
    match (held, stated) {
        (Value::Number(held), Value::Number(stated)) => {
            held == stated
                || ((held.is_f64() || stated.is_f64()) && held.as_f64() == stated.as_f64())
        }
        (Value::Array(held), Value::Array(stated)) => {
            held.len() == stated.len()
                && held
                    .iter()
                    .zip(stated)
                    .all(|(held, stated)| states(held, stated))
        }
        (Value::Object(held), Value::Object(stated)) => stated
            .iter()
            .all(|(key, stated)| states(slot(held, key), stated)),
        _ => held == stated,
    }
}

#[cfg(test)]
mod tests;
