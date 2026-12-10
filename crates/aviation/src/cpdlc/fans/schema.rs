//! The FANS-1/A type definitions and message texts of `schema.json`, built into static tables
//! by `build.rs` and looked up by name.

#[derive(Debug)]
pub(super) struct Fmt {
    pub label: Option<&'static str>,
    pub unit: Option<&'static str>,
    pub scale: f64,
    pub decimals: usize,
    pub formatter: Option<&'static str>,
}

#[derive(Debug)]
pub(super) struct Member {
    pub name: &'static str,
    pub ty: &'static str,
    pub optional: bool,
}

#[derive(Debug)]
pub(super) enum Ty {
    Int {
        lb: i64,
        bits: u32,
        /// Largest legal value, when the bits can hold more.
        ub: Option<i64>,
    },
    Bool,
    Null,
    Enum {
        bits: u32,
        values: &'static [&'static str],
    },
    Str {
        lb: usize,
        len_bits: u32,
        char_bits: u32,
        alphabet: Option<&'static [char]>,
        ub: Option<usize>,
    },
    Seq(&'static [Member]),
    Choice {
        bits: u32,
        alts: &'static [(&'static str, &'static str)],
    },
    SeqOf {
        lb: usize,
        len_bits: u32,
        ub: Option<usize>,
        of: &'static str,
    },
    Alias(&'static str),
}

#[derive(Debug)]
pub(super) struct TypeDef {
    pub ty: Ty,
    pub fmt: Fmt,
}

include!(concat!(env!("OUT_DIR"), "/fans_schema.rs"));

/// Alias chains in the schema are a few links long; a longer one is a loop.
const MAX_ALIAS_DEPTH: usize = 16;

/// The message text of an element tag, `CLIMB TO AND MAINTAIN [altitude]`.
pub(super) fn label(tag: &str) -> Option<&'static str> {
    let i = LABELS.binary_search_by_key(&tag, |l| l.0).ok()?;
    Some(LABELS[i].1)
}

pub(super) fn def(name: &str) -> Option<&'static TypeDef> {
    let i = TYPES.binary_search_by_key(&name, |t| t.0).ok()?;
    Some(&TYPES[i].1)
}

/// Follows aliases to the type that has the encoding, and its name.
pub(super) fn resolve(name: &str) -> Option<(&str, &'static Ty)> {
    let mut name = name;
    for _ in 0..MAX_ALIAS_DEPTH {
        match &def(name)?.ty {
            Ty::Alias(of) => name = of,
            ty => return Some((name, ty)),
        }
    }
    None
}

/// The first format with a unit or formatter along the alias chain.
pub(super) fn format_of(name: &str) -> Option<&'static Fmt> {
    let mut name = name;
    for _ in 0..MAX_ALIAS_DEPTH {
        let d = def(name)?;
        if d.fmt.unit.is_some() || d.fmt.formatter.is_some() {
            return Some(&d.fmt);
        }
        match &d.ty {
            Ty::Alias(of) => name = of,
            _ => return Some(&d.fmt),
        }
    }
    None
}

pub(super) fn label_of(name: &str) -> Option<&'static str> {
    let mut name = name;
    for _ in 0..MAX_ALIAS_DEPTH {
        let d = def(name)?;
        if let Some(l) = d.fmt.label {
            return Some(l);
        }
        match &d.ty {
            Ty::Alias(of) => name = of,
            _ => return None,
        }
    }
    None
}

/// The type a CHOICE uses for its alternative `alt`.
pub(super) fn alt_type(ty: &'static Ty, alt: &str) -> Option<&'static str> {
    match ty {
        Ty::Choice { alts, .. } => alts.iter().find(|a| a.0 == alt).map(|a| a.1),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_type_loads_and_every_reference_resolves() {
        assert!(TYPES.len() > 200);
        assert!(TYPES.is_sorted_by_key(|t| t.0) && LABELS.is_sorted_by_key(|l| l.0));
        assert_eq!(
            label("uM20Altitude"),
            Some("CLIMB TO AND MAINTAIN [altitude]")
        );
        for (name, d) in TYPES {
            assert!(resolve(name).is_some(), "{name}");
            let refs: Vec<&str> = match &d.ty {
                Ty::Seq(members) => members.iter().map(|m| m.ty).collect(),
                Ty::Choice { alts, .. } => alts.iter().map(|a| a.1).collect(),
                Ty::SeqOf { of, .. } | Ty::Alias(of) => vec![of],
                _ => Vec::new(),
            };
            for r in refs {
                assert!(resolve(r).is_some(), "{name} names {r}");
            }
        }
    }
}
