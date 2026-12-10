//! Unaligned PER reading of a schema type into a JSON value: a SEQUENCE becomes an object, a
//! CHOICE `{alternative: value}`, a SEQUENCE OF an array.

use sdrmm_dsp::coding::bits::BitReader;
use serde_json::{Map, Value, json};

use super::schema::{Member, Ty, resolve};

/// The value of type `name` at the reader, or `None` when the bits run out or hold a value
/// outside the type's range.
pub(super) fn decode_type(name: &str, b: &mut BitReader<'_>) -> Option<Value> {
    Some(match resolve(name)?.1 {
        Ty::Int { lb, bits, ub } => {
            let v = lb + i64::from(b.read(*bits)?);
            if ub.is_some_and(|ub| v > ub) {
                return None;
            }
            json!(v)
        }
        Ty::Bool => json!(b.read(1)? == 1),
        Ty::Null => Value::Null,
        Ty::Enum { bits, values } => json!(values.get(b.read(*bits)? as usize)?),
        Ty::Str {
            lb,
            len_bits,
            char_bits,
            alphabet,
            ub,
        } => json!(string(b, *lb, *len_bits, *char_bits, *alphabet, *ub)?),
        Ty::Seq(members) => sequence(members, b)?,
        Ty::Choice { bits, alts } => {
            let (alt, ty) = alts.get(b.read(*bits)? as usize)?;
            let mut out = Map::new();
            out.insert((*alt).to_owned(), decode_type(ty, b)?);
            Value::Object(out)
        }
        Ty::SeqOf {
            lb,
            len_bits,
            ub,
            of,
        } => {
            let n = lb + b.read(*len_bits)? as usize;
            if ub.is_some_and(|ub| n > ub) {
                return None;
            }
            Value::Array((0..n).map(|_| decode_type(of, b)).collect::<Option<_>>()?)
        }
        Ty::Alias(_) => return None,
    })
}

fn string(
    b: &mut BitReader<'_>,
    lb: usize,
    len_bits: u32,
    char_bits: u32,
    alphabet: Option<&[char]>,
    ub: Option<usize>,
) -> Option<String> {
    let len = lb + b.read(len_bits)? as usize;
    if ub.is_some_and(|ub| len > ub) {
        return None;
    }
    (0..len)
        .map(|_| {
            let c = b.read(char_bits)?;
            match alphabet {
                Some(a) => a.get(c as usize).copied(),
                None => char::from_u32(c),
            }
        })
        .collect()
}

fn sequence(members: &[Member], b: &mut BitReader<'_>) -> Option<Value> {
    let present: Vec<bool> = members
        .iter()
        .map(|m| {
            if m.optional {
                b.read(1).map(|v| v == 1)
            } else {
                Some(true)
            }
        })
        .collect::<Option<_>>()?;
    let mut out = Map::new();
    for (m, _) in members.iter().zip(present).filter(|(_, p)| *p) {
        out.insert(m.name.to_owned(), decode_type(m.ty, b)?);
    }
    Some(Value::Object(out))
}
