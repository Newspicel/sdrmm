//! Readers the maintenance layouts share, each matching what one piece of xng's patterns
//! matched.

use crate::acars::scan::{Cursor, digit, search, upper};

/// The line breaks `\r\n|\n\r|\n|\r`, in the order a pattern tries them.
pub(super) const LINE_BREAKS: [&str; 4] = ["\r\n", "\n\r", "\n", "\r"];

/// The line breaks `\r\n|\n|\r`, in the order a pattern tries them.
pub(super) const BREAKS: [&str; 3] = ["\r\n", "\n", "\r"];

/// `[A-Z0-9-]`.
pub(super) fn alnum_dash(c: char) -> bool {
    c.is_ascii_uppercase() || c.is_ascii_digit() || c == '-'
}

/// A regex `.`.
pub(super) fn not_newline(c: char) -> bool {
    c != '\n'
}

/// A regex `\S`.
pub(super) fn not_space(c: char) -> bool {
    !c.is_whitespace()
}

/// `(.{min,}?)\s*$`: the rest up to its trailing whitespace, at least `min` characters, and
/// no line break in it.
pub(super) fn up_to_spaces(c: Cursor<'_>, min: usize) -> Option<&str> {
    let rest = c.rest();
    let floor = match min.checked_sub(1) {
        Some(last) => rest
            .char_indices()
            .nth(last)
            .map(|(i, c)| i + c.len_utf8())?,
        None => 0,
    };
    let group = &rest[..floor.max(rest.trim_end().len())];
    (!group.contains('\n')).then_some(group)
}

/// `(\S.*?)\s*$`.
pub(super) fn word_up_to_spaces(c: Cursor<'_>) -> Option<&str> {
    c.peek()
        .is_some_and(not_space)
        .then(|| up_to_spaces(c, 1))
        .flatten()
}

/// `\s*(.*?)\s*$`: the rest without its surrounding whitespace.
pub(super) fn trimmed(mut c: Cursor<'_>) -> Option<&str> {
    c.skip_spaces();
    up_to_spaces(c, 0)
}

/// `[A-Z]{3}[0-9A-Z]{2}-[A-Z][0-9]{3}-[0-9]{4}`, an ACMS software part.
pub(super) fn software_part<'a>(c: &mut Cursor<'a>) -> Option<&'a str> {
    c.maybe(|c| {
        let start = *c;
        c.exactly(3, upper)?;
        c.exactly(2, |c| c.is_ascii_uppercase() || c.is_ascii_digit())?;
        c.lit("-")?;
        c.exactly(1, upper)?;
        c.exactly(3, digit)?;
        c.lit("-")?;
        c.exactly(4, digit)?;
        Some(c.since(start.pos()))
    })
}

/// The first ACMS software part anywhere in `s`.
pub(super) fn find_software_part(s: &str) -> Option<&str> {
    search(s, |mut c| software_part(&mut c))
}

/// `-?([0-9]+\.?[0-9]*|\.[0-9]+)`, the whole of `v`.
pub(super) fn is_decimal_number(v: &str) -> bool {
    let unsigned = v.strip_prefix('-').unwrap_or(v);
    let all_digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    match unsigned.split_once('.') {
        Some((int, frac)) => {
            all_digits(int) && all_digits(frac) && !(int.is_empty() && frac.is_empty())
        }
        None => !unsigned.is_empty() && all_digits(unsigned),
    }
}

/// `-?[0-9]+(\.[0-9]+)?`, the whole of `v`.
pub(super) fn is_plain_number(v: &str) -> bool {
    let unsigned = v.strip_prefix('-').unwrap_or(v);
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    match unsigned.split_once('.') {
        Some((int, frac)) => digits(int) && digits(frac),
        None => digits(unsigned),
    }
}

/// `[A-Z]{4}` twice, as one nine-character `DEP ARR` field.
pub(super) fn airport_pair(s: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(s);
    let departure = c.exactly(4, upper)?;
    c.lit(" ")?;
    let arrival = c.exactly(4, upper)?;
    c.at_end().then_some((departure, arrival))
}
