//! Table-driven unaligned PER (X.691) decoder for the ATN-B1 ASN.1 modules: ULCS and ACSE,
//! protected-mode CPDLC, CM and ADS-C v2. Ported from xng (MIT, Kevin Elliott and the xng
//! contributors).
//!
//! `schema.json` describes each ASN.1 type: its kind, members, PER-visible constraints,
//! defaults and enumeration names, compiled by xng from the ICAO module text. A value decodes
//! only when it uses the whole buffer ([`decode_complete`]).
//!
//! Values come out as JSON named after the ASN.1 definitions: a SEQUENCE is an object of the
//! members present (DEFAULT members filled in), a CHOICE an object with one key, a SEQUENCE OF
//! an array, an ENUMERATED its name (the number when unknown), a character string a string, a
//! BIT STRING `{"bits": n, "hex": ".."}` and an OCTET STRING, OBJECT IDENTIFIER or ANY
//! `{"hex": ".."}`.

use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Deserialize;
use serde_json::{Map, Value, json};

/// One PER constraint: flags (1 semi-constrained, 2 constrained, 4 extensible), range bits,
/// effective bits, lower and upper bound.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Constraint(i64, i64, i64, i64, i64);

const SEMI_CONSTRAINED: i64 = 1;
const CONSTRAINED: i64 = 2;
const EXTENSIBLE: i64 = 4;
const MAX_DEPTH: usize = 64;

impl Constraint {
    fn flags(self) -> i64 {
        self.0
    }
    fn range_bits(self) -> i64 {
        self.1
    }
    fn effective_bits(self) -> i64 {
        self.2
    }
    fn lower(self) -> i64 {
        self.3
    }
    fn upper(self) -> i64 {
        self.4
    }
    fn extensible(self) -> bool {
        self.flags() & EXTENSIBLE != 0
    }
}

/// Value and size constraints, plus the permitted-alphabet code table.
#[derive(Debug, Clone, Deserialize)]
pub struct Constraints {
    v: Constraint,
    s: Constraint,
    #[serde(default)]
    c2v: Option<Vec<i32>>,
}

#[derive(Debug, Deserialize)]
pub struct Member {
    /// The ASN.1 member name.
    pub n: String,
    /// The member's type, an index into the type table.
    pub t: usize,
    /// OPTIONAL or DEFAULT.
    #[serde(default)]
    o: u8,
    #[serde(default)]
    pc: Option<Constraints>,
    /// The DEFAULT value, filled in when the member is absent.
    #[serde(default)]
    dv: Option<Value>,
    /// An extension addition, after the extension marker.
    #[serde(default)]
    x: u8,
}

#[derive(Debug, Deserialize)]
pub struct Type {
    /// The ASN.1 type name.
    pub n: String,
    /// SEQUENCE, CHOICE, `SEQUENCE_OF`, INT, BIGINT, ENUM, BOOL, NULL, STR, BITS, OCTETS, OID,
    /// RELOID or ANY.
    pub k: String,
    #[serde(default)]
    pc: Option<Constraints>,
    #[serde(default)]
    pub el: Vec<Member>,
    /// SEQUENCE: how many root members are OPTIONAL or DEFAULT.
    #[serde(default)]
    roms: usize,
    /// SEQUENCE, CHOICE, ENUMERATED: has an extension marker.
    #[serde(default)]
    ext: u8,
    /// CHOICE: the textual index of each root alternative in canonical tag order, when that
    /// is not the textual order.
    #[serde(default)]
    canon: Option<Vec<usize>>,
    /// ENUMERATED: how many items are in the root.
    #[serde(default)]
    roots: usize,
    /// (value, name) pairs in PER index order.
    #[serde(default, rename = "enum")]
    enums: Vec<(i64, String)>,
}

#[derive(Debug, Deserialize)]
pub struct Schema {
    roots: HashMap<String, usize>,
    types: Vec<Type>,
    #[serde(skip)]
    by_name: HashMap<String, usize>,
}

impl Schema {
    /// The ATN-B1 schema, parsed on first use. `None` only if the embedded tables are broken,
    /// which the tests rule out.
    pub fn atn() -> Option<&'static Self> {
        static SCHEMA: OnceLock<Option<Schema>> = OnceLock::new();
        SCHEMA.get_or_init(Self::load).as_ref()
    }

    fn load() -> Option<Self> {
        let mut s: Self = serde_json::from_str(include_str!("schema.json")).ok()?;
        s.by_name = s
            .types
            .iter()
            .enumerate()
            .map(|(i, t)| (t.n.clone(), i))
            .collect();
        Some(s)
    }

    /// A type's index by its ASN.1 name.
    pub fn type_id(&self, name: &str) -> Option<usize> {
        self.roots
            .get(name)
            .or_else(|| self.by_name.get(name))
            .copied()
    }

    pub fn ty(&self, id: usize) -> Option<&Type> {
        self.types.get(id)
    }

    #[cfg(test)]
    pub fn has_root(&self, name: &str) -> bool {
        self.roots.contains_key(name)
    }
}

/// The constraints of an OCTET STRING based type that has none of its own.
const OCTET_STRING_VALUE: Constraint = Constraint(CONSTRAINED, 8, 8, 0, 255);
const OCTET_STRING_SIZE: Constraint = Constraint(SEMI_CONSTRAINED, -1, -1, 0, 0);

/// A bit reader over bytes, most significant bit first.
struct Bits<'a> {
    buf: &'a [u8],
    nbits: usize,
    pos: usize,
}

impl<'a> Bits<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self::first(buf, buf.len() * 8)
    }

    fn first(buf: &'a [u8], nbits: usize) -> Self {
        Bits { buf, nbits, pos: 0 }
    }

    fn bit_at(&self, i: usize) -> u32 {
        u32::from((self.buf[i / 8] >> (7 - i % 8)) & 1)
    }

    /// Up to 31 bits as a number; `None` when the data runs out.
    fn get(&mut self, n: usize) -> Option<u32> {
        if n > 31 || self.pos + n > self.nbits {
            return None;
        }
        let v = (0..n).fold(0u32, |v, i| (v << 1) | self.bit_at(self.pos + i));
        self.pos += n;
        Some(v)
    }

    /// `n` bits packed most significant first into bytes.
    fn get_many(&mut self, n: usize) -> Option<Vec<u8>> {
        if self.pos + n > self.nbits {
            return None;
        }
        let mut out = vec![0u8; n.div_ceil(8)];
        for i in 0..n {
            out[i / 8] |= (self.bit_at(self.pos + i) as u8) << (7 - i % 8);
        }
        self.pos += n;
        Some(out)
    }

    /// An X.691 length determinant, constrained when `ebits` is not negative. The flag marks
    /// a 16K fragment that more follow.
    fn length(&mut self, ebits: i64) -> Option<(usize, bool)> {
        if ebits >= 0 {
            return Some((self.get(ebits as usize)? as usize, false));
        }
        let v = self.get(8)?;
        if v & 0x80 == 0 {
            return Some(((v & 0x7F) as usize, false));
        }
        if v & 0x40 == 0 {
            let lo = self.get(8)?;
            return Some(((((v & 0x3F) << 8) | lo) as usize, false));
        }
        let m = v & 0x3F;
        if !(1..=4).contains(&m) {
            return None;
        }
        Some((16384 * m as usize, true))
    }

    /// A normally small length, as extension bitmaps give theirs.
    fn ns_length(&mut self) -> Option<usize> {
        if self.get(1)? == 0 {
            return Some(self.get(6)? as usize + 1);
        }
        match self.length(-1)? {
            (n, false) => Some(n),
            _ => None,
        }
    }

    /// A normally small non-negative whole number (X.691 11.6).
    fn nsnnwn(&mut self) -> Option<u32> {
        if self.get(1)? == 0 {
            return self.get(6);
        }
        match self.length(-1)? {
            (n @ 1..=4, false) => self.get(8 * n),
            _ => None,
        }
    }

    /// A constrained whole number of `n` bits, more than 31 allowed.
    fn whole(&mut self, n: usize) -> Option<u64> {
        if n <= 31 {
            return self.get(n).map(u64::from);
        }
        if n > 64 {
            return None;
        }
        let hi = u64::from(self.get(31)?);
        let lo = self.whole(n - 31)?;
        Some((hi << (n - 31)) | lo)
    }

    /// Reads an extension bit when `c` is extensible: true when it is set.
    fn extended(&mut self, c: Constraint) -> Option<bool> {
        Some(c.extensible() && self.get(1)? == 1)
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// A big-endian two's complement integer.
fn int_from_bytes(b: &[u8]) -> Option<i64> {
    let mut s = b;
    while s.len() > 1 && ((s[0] == 0x00 && s[1] & 0x80 == 0) || (s[0] == 0xFF && s[1] & 0x80 != 0))
    {
        s = &s[1..];
    }
    let Some(&first) = s.first() else {
        return Some(0);
    };
    if s.len() > 8 {
        return None;
    }
    let sign: i64 = if first & 0x80 != 0 { -1 } else { 0 };
    Some(s.iter().fold(sign, |v, &x| (v << 8) | i64::from(x)))
}

struct Decoder<'s> {
    s: &'s Schema,
    depth: usize,
}

impl Decoder<'_> {
    fn decode(&mut self, t: usize, pc: Option<&Constraints>, b: &mut Bits) -> Option<Value> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return None;
        }
        let s = self.s;
        let ty = s.ty(t)?;
        let pc = pc.or(ty.pc.as_ref());
        let v = match ty.k.as_str() {
            "SEQUENCE" => self.sequence(ty, b),
            "CHOICE" => self.choice(ty, pc, b),
            "SEQUENCE_OF" => self.sequence_of(ty, pc, b),
            "INT" | "BIGINT" => integer(pc, b).map(Value::from),
            "ENUM" => enumerated(ty, pc, b),
            "BOOL" => b.get(1).map(|x| Value::Bool(x == 1)),
            "NULL" => Some(Value::Null),
            "STR" | "OCTETS" | "OID" | "RELOID" | "BITS" => octet_string(ty, pc, b),
            "ANY" => any(b),
            _ => None,
        };
        self.depth -= 1;
        v
    }

    fn sequence(&mut self, ty: &Type, b: &mut Bits) -> Option<Value> {
        let extended = ty.ext != 0 && b.get(1)? == 1;
        let presence = b.get_many(ty.roms)?;
        let mut present = Bits::first(&presence, ty.roms);
        let mut out = Map::new();
        for m in ty.el.iter().filter(|m| m.x == 0) {
            if m.o != 0 && present.get(1) == Some(0) {
                if let Some(d) = self.default(m) {
                    out.insert(m.n.clone(), d);
                }
                continue;
            }
            out.insert(m.n.clone(), self.decode(m.t, m.pc.as_ref(), b)?);
        }
        if extended {
            self.additions(ty, b, &mut out)?;
        }
        for m in ty.el.iter().filter(|m| m.x != 0) {
            if let Some(d) = self.default(m) {
                out.entry(m.n.clone()).or_insert(d);
            }
        }
        Some(Value::Object(out))
    }

    /// The extension additions of a SEQUENCE; those the schema does not know are skipped.
    fn additions(&mut self, ty: &Type, b: &mut Bits, out: &mut Map<String, Value>) -> Option<()> {
        let n = b.ns_length()?;
        let map = b.get_many(n)?;
        let mut present = Bits::first(&map, n);
        for m in ty.el.iter().filter(|m| m.x != 0) {
            match present.get(1) {
                None => break,
                Some(0) => {}
                Some(_) => {
                    let v = self.open_type(m.t, m.pc.as_ref(), b)?;
                    out.insert(m.n.clone(), v);
                }
            }
        }
        while let Some(bit) = present.get(1) {
            if bit == 1 {
                open_type_bytes(b)?;
            }
        }
        Some(())
    }

    /// A member's DEFAULT value, shaped like a decoded value.
    fn default(&self, m: &Member) -> Option<Value> {
        let d = m.dv.as_ref()?;
        let ty = self.s.ty(m.t)?;
        Some(match (ty.k.as_str(), d.as_i64()) {
            ("ENUM", Some(n)) => ty
                .enums
                .iter()
                .find(|(v, _)| *v == n)
                .map_or(json!(n), |(_, name)| json!(name)),
            ("BOOL", Some(n)) => json!(n != 0),
            _ => d.clone(),
        })
    }

    fn choice(&mut self, ty: &Type, pc: Option<&Constraints>, b: &mut Bits) -> Option<Value> {
        let mut ct = pc.map(|c| c.v);
        if let Some(c) = ct
            && b.extended(c)?
        {
            ct = None;
        }
        let (idx, open) = match ct {
            Some(c) if c.range_bits() >= 0 => {
                let v = i64::from(b.get(c.range_bits() as usize)?);
                if v > c.upper() {
                    return None;
                }
                let idx = v as usize;
                let idx = match &ty.canon {
                    Some(canon) => *canon.get(idx)?,
                    None => idx,
                };
                (idx, false)
            }
            _ => {
                if ty.ext == 0 {
                    return None;
                }
                let n = b.nsnnwn()? as usize;
                let i = ty.el.iter().enumerate().filter(|(_, m)| m.x != 0).nth(n)?.0;
                (i, true)
            }
        };
        let m = ty.el.get(idx)?;
        let v = if open {
            self.open_type(m.t, m.pc.as_ref(), b)?
        } else {
            self.decode(m.t, m.pc.as_ref(), b)?
        };
        let mut out = Map::new();
        out.insert(m.n.clone(), v);
        Some(Value::Object(out))
    }

    fn sequence_of(&mut self, ty: &Type, pc: Option<&Constraints>, b: &mut Bits) -> Option<Value> {
        let elm = ty.el.first()?;
        let mut ct = pc.map(|c| c.s);
        if let Some(c) = ct
            && b.extended(c)?
        {
            ct = None;
        }
        let mut n: i64 = match ct {
            Some(c) if c.effective_bits() >= 0 => {
                i64::from(b.get(c.effective_bits() as usize)?) + c.lower()
            }
            _ => -1,
        };
        let mut out = Vec::new();
        loop {
            let mut repeat = false;
            if n < 0 {
                let (len, more) = b.length(ct.map_or(-1, Constraint::effective_bits))?;
                n = len as i64;
                repeat = more;
            }
            for _ in 0..n {
                out.push(self.decode(elm.t, elm.pc.as_ref(), b)?);
            }
            n = -1;
            if !repeat {
                break;
            }
        }
        Some(Value::Array(out))
    }

    /// An open type: a length-prefixed octet string holding the value, padded with zero bits.
    fn open_type(&mut self, t: usize, pc: Option<&Constraints>, b: &mut Bits) -> Option<Value> {
        let buf = open_type_bytes(b)?;
        let mut inner = Bits::new(&buf);
        let v = self.decode(t, pc, &mut inner)?;
        let padding = inner.nbits - inner.pos;
        let ok = (padding < 8 || (inner.pos == 0 && inner.nbits == 8))
            && inner.get(padding.min(31)) == Some(0);
        ok.then_some(v)
    }
}

fn open_type_bytes(b: &mut Bits) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    loop {
        let (n, repeat) = b.length(-1)?;
        buf.extend(b.get_many(n * 8)?);
        if !repeat {
            break;
        }
    }
    Some(buf)
}

fn integer(pc: Option<&Constraints>, b: &mut Bits) -> Option<i64> {
    let mut ct = pc.map(|c| c.v);
    if let Some(c) = ct
        && b.extended(c)?
    {
        ct = None;
    }
    if let Some(c) = ct
        && c.flags() != 0
        && c.range_bits() >= 0
    {
        let v = b.whole(c.range_bits() as usize)?;
        return Some((v as i64).wrapping_add(c.lower()));
    }
    let semi = ct.is_some_and(|c| c.flags() & SEMI_CONSTRAINED != 0);
    let mut bytes = if semi { vec![0u8] } else { Vec::new() };
    loop {
        let (n, repeat) = b.length(-1)?;
        bytes.extend(b.get_many(n * 8)?);
        if !repeat {
            break;
        }
    }
    let v = int_from_bytes(&bytes)?;
    match ct {
        Some(c) if c.lower() != 0 => v.checked_add(c.lower()),
        _ => Some(v),
    }
}

fn enumerated(ty: &Type, pc: Option<&Constraints>, b: &mut Bits) -> Option<Value> {
    let c = pc?.v;
    let idx = if b.extended(c)? || c.range_bits() < 0 {
        if ty.ext == 0 {
            return None;
        }
        let v = b.nsnnwn()? as usize + ty.roots;
        if v >= ty.enums.len() {
            return None;
        }
        v
    } else {
        let v = b.get(c.range_bits() as usize)? as usize;
        if v >= ty.roots {
            return None;
        }
        v
    };
    let (_, name) = ty.enums.get(idx)?;
    Some(json!(name))
}

/// How the characters or bits of a string are sent.
struct StringForm<'a> {
    value: Constraint,
    size: Constraint,
    unit_bits: i64,
    alphabet: Option<&'a Vec<i32>>,
}

impl<'a> StringForm<'a> {
    fn of(ty: &Type, pc: Option<&'a Constraints>, b: &mut Bits) -> Option<Self> {
        let bit_string = ty.k == "BITS";
        let canonical_bits = if bit_string { 1 } else { 8 };
        let (value, size) = pc.map_or((OCTET_STRING_VALUE, OCTET_STRING_SIZE), |c| (c.v, c.s));
        if b.extended(size)? {
            return Some(Self {
                value: OCTET_STRING_VALUE,
                size: OCTET_STRING_SIZE,
                unit_bits: canonical_bits,
                alphabet: None,
            });
        }
        let unit_bits = if !bit_string && value.flags() & CONSTRAINED != 0 {
            value.range_bits()
        } else {
            canonical_bits
        };
        Some(Self {
            value,
            size,
            unit_bits,
            alphabet: pc.and_then(|c| c.c2v.as_ref()),
        })
    }
}

fn octet_string(ty: &Type, pc: Option<&Constraints>, b: &mut Bits) -> Option<Value> {
    let bit_string = ty.k == "BITS";
    let form = StringForm::of(ty, pc, b)?;
    let fixed = form.size.effective_bits() == 0;
    let mut data: Vec<u8> = Vec::new();
    let mut nbits = 0usize;
    let mut first = true;
    loop {
        let (n, repeat) = if fixed && first {
            (form.size.upper(), false)
        } else {
            let (len, repeat) = b.length(form.size.effective_bits())?;
            (len as i64 + form.size.lower(), repeat)
        };
        first = false;
        let n = usize::try_from(n).ok()?;
        if bit_string {
            let bytes = b.get_many(n)?;
            for i in 0..n {
                let bit = (bytes[i / 8] >> (7 - i % 8)) & 1;
                if nbits.is_multiple_of(8) {
                    data.push(0);
                }
                if let Some(last) = data.last_mut() {
                    *last |= bit << (7 - nbits % 8);
                }
                nbits += 1;
            }
        } else {
            for _ in 0..n {
                data.push(character(b, &form)?);
            }
        }
        if !repeat || fixed {
            break;
        }
    }
    Some(match ty.k.as_str() {
        "BITS" => json!({ "bits": nbits, "hex": hex(&data) }),
        "STR" => json!(data.iter().map(|&c| c as char).collect::<String>()),
        _ => json!({ "hex": hex(&data) }),
    })
}

/// One character of a known-multiplier string (X.691 30.5). A character is sent as its own
/// value when every permitted value fits the bits, else as an index into the alphabet.
fn character(b: &mut Bits, form: &StringForm) -> Option<u8> {
    if !(1..=31).contains(&form.unit_bits) {
        return None;
    }
    let ub = form.value.upper();
    let code = i64::from(b.get(form.unit_bits as usize)?);
    let mut lb = form.value.lower();
    if ub < (1i64 << form.unit_bits) {
        lb = 0;
    } else if let Some(map) = form.alphabet {
        return u8::try_from(*map.get(usize::try_from(code).ok()?)?).ok();
    }
    if lb == 0 && form.unit_bits == 8 {
        return u8::try_from(code).ok();
    }
    let ch = code + lb;
    if ch > ub {
        return None;
    }
    u8::try_from(ch).ok()
}

fn any(b: &mut Bits) -> Option<Value> {
    let mut data = Vec::new();
    loop {
        let (n, repeat) = b.length(-1)?;
        if n == 0 && !data.is_empty() {
            break;
        }
        data.extend(b.get_many(n * 8)?);
        if !repeat {
            break;
        }
    }
    Some(json!({ "hex": hex(&data) }))
}

/// Decodes `buf` as the named type, which must use the whole buffer but the zero padding of
/// its last octet, as X.691 requires of a complete encoding.
pub fn decode_complete(type_name: &str, buf: &[u8]) -> Option<Value> {
    let s = Schema::atn()?;
    let t = s.type_id(type_name)?;
    let mut b = Bits::new(buf);
    let v = Decoder { s, depth: 0 }.decode(t, None, &mut b)?;
    let consumed = if b.pos > 0 {
        b.pos.div_ceil(8)
    } else if buf.first() == Some(&0) {
        1
    } else {
        return None;
    };
    (consumed == buf.len()).then_some(v)
}

/// The bytes of a decoded BIT STRING or OCTET STRING value.
pub fn value_bytes(v: &Value) -> Option<Vec<u8>> {
    let h = v.get("hex")?.as_str()?;
    (0..h.len() / 2)
        .map(|i| u8::from_str_radix(h.get(2 * i..2 * i + 2)?, 16).ok())
        .collect()
}

/// The one alternative of a decoded CHOICE value.
pub fn choice(v: &Value) -> Option<(&str, &Value)> {
    let m = v.as_object()?;
    if m.len() != 1 {
        return None;
    }
    m.iter().next().map(|(k, v)| (k.as_str(), v))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cpdlc::atn::{build_downlink_wilco_for_test, fully_encoded};

    #[test]
    fn tables_load() {
        let s = Schema::atn().expect("schema");
        for root in [
            "ACSE-apdu",
            "Fully-encoded-data",
            "ADSAircraftPDUs",
            "ADSReport",
            "CMAircraftMessage",
        ] {
            assert!(s.has_root(root), "{root}");
        }
    }

    #[test]
    fn fully_encoded_data_and_cpdlc_wilco() {
        let fed = fully_encoded(&build_downlink_wilco_for_test());
        let v = decode_complete("Fully-encoded-data", &fed).expect("F-E-D");
        let pdv = &v[0];
        assert_eq!(pdv["presentation-context-identifier"], 3);
        let (alt, bits) = choice(&pdv["presentation-data-values"]).expect("choice");
        assert_eq!(alt, "arbitrary");
        let app = value_bytes(bits).expect("bytes");
        let pdu = decode_complete("ProtectedAircraftPDUs", &app).expect("PDU");
        assert_eq!(choice(&pdu).expect("choice").0, "send");
    }

    #[test]
    fn trailing_octets_are_rejected() {
        let mut fed = fully_encoded(&build_downlink_wilco_for_test());
        fed.push(0);
        assert!(decode_complete("Fully-encoded-data", &fed).is_none());
    }

    #[test]
    fn integers_drop_redundant_sign_octets() {
        assert_eq!(int_from_bytes(&[]), Some(0));
        assert_eq!(int_from_bytes(&[0x00, 0x7F]), Some(127));
        assert_eq!(int_from_bytes(&[0xFF, 0x80]), Some(-128));
        assert_eq!(int_from_bytes(&[0x01; 9]), None);
    }
}
