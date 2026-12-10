//! The text layouts of the character applications, read by hand: each function matches what
//! one of xng's patterns matches, leftmost first.

use crate::acars::scan::{Cursor, after_word, alnum, digit, has_word, is_hhmm, search, upper};

const IMIS: [&str; 5] = ["AFN", "TI2", "DC1", "OC1", "FS1"];

/// A NAT track: a letter, or the word some centers send (`FOXTROT`).
const NAT_WORDS: [&str; 26] = [
    "ALPHA", "BRAVO", "CHARLIE", "DELTA", "ECHO", "FOXTROT", "GOLF", "HOTEL", "INDIA", "JULIETT",
    "KILO", "LIMA", "MIKE", "NOVEMBER", "OSCAR", "PAPA", "QUEBEC", "ROMEO", "SIERRA", "TANGO",
    "UNIFORM", "VICTOR", "WHISKEY", "XRAY", "YANKEE", "ZULU",
];

pub(super) struct Envelope<'a> {
    pub prefix: &'a str,
    pub address: &'a str,
    pub imi: &'a str,
    pub imi_start: usize,
}

/// The lengths an H1 sublabel prefix can take, most first: `#M1B` on downlinks, `- #M1` or
/// `- #M1B` on uplinks, or none.
fn prefix_lengths(text: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let mut c = Cursor::new(text);
    if c.eat("-") {
        c.eat(" ");
        if c.lit("#").is_some() && c.exactly(2, alnum).is_some() {
            if c.peek() == Some('B') {
                out.push(c.pos() + 1);
            }
            out.push(c.pos());
        }
    } else if c.eat("#") && c.exactly(2, alnum).is_some() && c.eat("B") {
        out.push(c.pos());
    }
    out.push(0);
    out
}

/// `[prefix]/<address 7 or 4>.<IMI>/`.
pub(super) fn envelope(text: &str) -> Option<Envelope<'_>> {
    prefix_lengths(text).into_iter().find_map(|p| {
        let mut c = Cursor::new(text);
        c.lit(&text[..p])?;
        c.eat("/");
        [7, 4].into_iter().find_map(|n| {
            let mut c = c;
            let address = c.exactly(n, alnum)?;
            c.lit(".")?;
            let imi_start = c.pos();
            let imi = c.one_of(&IMIS)?;
            c.lit("/")?;
            Some(Envelope {
                prefix: &text[..p],
                address,
                imi,
                imi_start,
            })
        })
    })
}

/// Where the four hex digits of a trailing CRC start, and their value.
pub(super) fn text_crc(signed: &str) -> Option<(usize, u16)> {
    let trimmed = signed.trim_end();
    let start = trimmed.len().checked_sub(4)?;
    let digits = trimmed.get(start..)?;
    if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some((start, u16::from_str_radix(digits, 16).ok()?))
}

/// JAERO's `\n\t` (and `\r\n\t`) line ends as `\r\n`, in one pass.
pub(super) fn jaero_to_crlf(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("\n\t") {
        let head = &rest[..i];
        out.push_str(head.strip_suffix('\r').unwrap_or(head));
        out.push_str("\r\n");
        rest = &rest[i + 2..];
    }
    out.push_str(rest);
    out
}

/// `/PIKCLYA.CLA 1042 261201 EGGX ...`: the address and the clearance from its type on.
pub(super) fn bare_clearance(text: &str) -> Option<(&str, &str)> {
    let mut c = Cursor::new(text);
    c.eat("/");
    let address = c.exactly(7, alnum)?;
    c.lit(".")?;
    let rest = c.rest();
    c.one_of(&["RCD", "CDA", "RCL", "CLA"])?;
    c.lit(" ")?;
    c.exactly(4, digit)?;
    c.lit(" ")?;
    c.exactly(6, digit)?;
    c.lit(" ")?;
    c.exactly(4, upper)?;
    Some((address, rest))
}

/// `<code 3><airport 4 or 3 and a space><type>`, the whole text.
pub(super) fn atis_request(s: &str) -> Option<(&str, &str, &str)> {
    let mut c = Cursor::new(s);
    let code = c.exactly(3, digit)?;
    let start = c.pos();
    [4, 3].into_iter().find_map(|n| {
        let mut c = c;
        c.exactly(n, upper)?;
        if n == 3 {
            c.lit(" ")?;
        }
        let airport = &s[start..c.pos()];
        let kind = c.exactly(1, upper)?;
        c.at_end().then_some((code, airport, kind))
    })
}

pub(super) struct AtisHeader<'a> {
    pub airport: &'a str,
    pub kind: Option<&'a str>,
    pub letter: Option<&'a str>,
    /// Where the letter ends, or the header when it has none.
    pub after: usize,
}

/// `KJFK ARR ATIS INFO A`, `YSSY D-ATIS ARR INFORMATION B.`.
pub(super) fn atis_header(first: &str) -> Option<AtisHeader<'_>> {
    let mut c = Cursor::new(first);
    let airport = c.run(3, 4, upper)?;
    c.spaces()?;
    let mut kind = None;
    let mut k = c;
    if let Some(x) = k.one_of(&["ARR", "DEP", "ENR", "COM"])
        && k.spaces().is_some()
    {
        kind = Some(x);
        c = k;
    }
    c.eat("D-");
    c.lit("ATIS")?;
    let mut k = c;
    if k.spaces().is_some()
        && let Some(x) = k.one_of(&["ARR", "DEP"])
    {
        kind = kind.or(Some(x));
        c = k;
    }
    let mut k = c;
    if k.spaces().is_some() && k.eat("INFO") {
        k.eat("RMATION");
        c = k;
    }
    let mut letter = None;
    let mut k = c;
    if k.spaces().is_some()
        && let Some(l) = k.exactly(1, upper)
        && (k.at_end() || k.peek().is_some_and(|n| n.is_whitespace() || n == '.'))
    {
        letter = Some(l);
        c = k;
    }
    Some(AtisHeader {
        airport,
        kind,
        letter,
        after: c.pos(),
    })
}

/// ` 0530Z`: the time and where the match ends.
pub(super) fn atis_time_after(s: &str) -> Option<(&str, usize)> {
    let mut c = Cursor::new(s);
    c.spaces()?;
    let time = c.hhmm()?;
    c.lit("Z")?;
    Some((time, c.pos()))
}

/// `ATIS YSSY N`: the airport, the letter and where the last of them ends.
pub(super) fn atis_airport_after(first: &str) -> Option<(&str, Option<&str>, usize)> {
    let mut c = Cursor::new(first);
    c.lit("ATIS")?;
    c.spaces()?;
    let airport = c.exactly(4, upper)?;
    let mut k = c;
    if k.spaces().is_some()
        && let Some(l) = k.exactly(1, upper)
        && (k.at_end() || k.peek().is_some_and(char::is_whitespace))
    {
        return Some((airport, Some(l), k.pos()));
    }
    Some((airport, None, c.pos()))
}

/// ` 080527`: the `hhmm` of a `ddhhmm` and where it ends.
pub(super) fn atis_ddhhmm_after(s: &str) -> Option<(&str, usize)> {
    let mut c = Cursor::new(s);
    c.spaces()?;
    c.exactly(2, digit)?;
    let time = c.hhmm()?;
    let end = c.pos();
    (c.at_end() || c.peek().is_some_and(char::is_whitespace)).then_some((time, end))
}

/// The first `hhmmZ` word.
pub(super) fn atis_zulu(s: &str) -> Option<&str> {
    search(s, |mut c| {
        if !c.at_boundary() {
            return None;
        }
        let start = c.pos();
        c.hhmm()?;
        c.lit("Z")?;
        c.at_boundary().then(|| &s[start..start + 4])
    })
}

pub(super) fn atis_unavailable(s: &str) -> bool {
    let not_available = after_word(s, "INFORMATION NOT", |mut c| {
        c.eat(" ");
        c.lit("AVAILABLE")?;
        c.at_boundary().then_some(())
    });
    not_available.is_some() || has_word(s, "CONTRACT TERMINATED")
}

/// `N4530.5W07330.0` as `[N, 45, 30, 5, W, 073, 30, 0]`.
pub(super) fn afn_position(s: &str) -> Option<[&str; 8]> {
    let mut c = Cursor::new(s);
    let ns = c.one_of(&["N", "S"])?;
    let (a, b, d) = (
        c.exactly(2, digit)?,
        c.exactly(2, digit)?,
        c.exactly(1, digit)?,
    );
    let ew = c.one_of(&["E", "W"])?;
    let (e, f, g) = (
        c.exactly(3, digit)?,
        c.exactly(2, digit)?,
        c.exactly(1, digit)?,
    );
    c.at_end().then_some([ns, a, b, d, ew, e, f, g])
}

pub(super) struct Rcl<'a> {
    pub sequence: &'a str,
    pub flight: &'a str,
    pub via: &'a str,
    pub entry_time: &'a str,
    pub mach: &'a str,
    pub level: &'a str,
    pub remarks: Option<&'a str>,
}

/// `RCL 123 FLIGHT-ENTRY/hhmm M080F350 -RMK/...`, the whole text.
pub(super) fn rcl(s: &str) -> Option<Rcl<'_>> {
    let mut c = Cursor::new(s);
    c.lit("RCL")?;
    c.spaces()?;
    let sequence = c.exactly(3, digit)?;
    c.spaces()?;
    let flight = c.run(2, 8, alnum)?;
    c.lit("-")?;
    let via = c.run(2, 11, alnum)?;
    c.lit("/")?;
    let entry_time = c.hhmm()?;
    c.spaces()?;
    c.lit("M")?;
    let mach = c.exactly(3, digit)?;
    c.lit("F")?;
    let level = c.exactly(3, digit)?;
    let mut k = c;
    let remarks = if k.spaces().is_some() && k.eat("-RMK/") {
        k.rest_of_text()
    } else {
        None
    };
    if remarks.is_none() && !c.at_end() {
        return None;
    }
    Some(Rcl {
        sequence,
        flight,
        via,
        entry_time,
        mach,
        level,
        remarks,
    })
}

pub(super) struct ClearanceHeader<'a> {
    pub message_type: &'a str,
    pub hhmm: &'a str,
    pub yymmdd: &'a str,
    pub facility: &'a str,
    pub sequence: Option<&'a str>,
    pub end: usize,
}

/// `CLA 1359 261201 EGGX CLRNCE 045`.
pub(super) fn clearance_header(s: &str) -> Option<ClearanceHeader<'_>> {
    let mut c = Cursor::new(s);
    let message_type = c.one_of(&["RCD", "CLD", "CDA", "RCL", "CLX", "CLA", "FSM"])?;
    c.spaces()?;
    let hhmm = c.exactly(4, digit)?;
    c.spaces()?;
    let yymmdd = c.exactly(6, digit)?;
    c.spaces()?;
    let facility = c.exactly(4, upper)?;
    [(true, true), (true, false), (false, true), (false, false)]
        .into_iter()
        .find_map(|(label, numbered)| {
            let mut k = c;
            if label {
                k.spaces()?;
                k.one_of(&["PDC", "CLRNCE"])?;
            }
            let sequence = if numbered {
                k.spaces()?;
                Some(k.exactly(3, digit)?)
            } else {
                None
            };
            k.at_boundary().then_some(ClearanceHeader {
                message_type,
                hhmm,
                yymmdd,
                facility,
                sequence,
                end: k.pos(),
            })
        })
}

/// `PDC 123` or `123` opening a body: the number and where it ends.
pub(super) fn sequence(s: &str) -> Option<(&str, usize)> {
    [true, false].into_iter().find_map(|labelled| {
        let mut c = Cursor::new(s);
        if labelled {
            c.one_of(&["PDC", "CLRNCE"])?;
            c.spaces()?;
        }
        let n = c.exactly(3, digit)?;
        c.at_boundary().then_some((n, c.pos()))
    })
}

/// `<flight> <subject> <status> <remarks>` of a flight system message.
pub(super) fn fsm_status(s: &str) -> Option<(&str, &str, &str, &str)> {
    let mut c = Cursor::new(s);
    let flight = c.run(2, 8, alnum)?;
    c.spaces()?;
    let subject = c.one_of(&["RCD", "CDA", "RCL", "CLA", "ATIS", "DCL", "OCL"])?;
    c.spaces()?;
    let status = c.run(1, usize::MAX, upper)?;
    if !c.at_boundary() {
        return None;
    }
    c.skip_spaces();
    Some((flight, subject, status, c.rest_of_text()?))
}

/// `<flight> CLRD TO <destination>`.
pub(super) fn cleared_to(s: &str) -> Option<(&str, &str)> {
    search(s, |mut c| {
        if !c.at_boundary() {
            return None;
        }
        let flight = c.run(2, 8, alnum)?;
        c.lit(" CLRD TO ")?;
        let destination = c.exactly(4, upper)?;
        c.at_boundary().then_some((flight, destination))
    })
}

/// `\bWORD <token>\b`: the token read by `token` after the first `word` it follows.
fn token_after<'a>(
    s: &'a str,
    word: &str,
    token: impl Fn(&mut Cursor<'a>) -> Option<()>,
) -> Option<&'a str> {
    after_word(s, word, |mut c| {
        let start = c.pos();
        token(&mut c)?;
        c.at_boundary().then(|| &s[start..c.pos()])
    })
}

fn runway_token(c: &mut Cursor<'_>) -> Option<()> {
    c.exactly(2, digit)?;
    c.one_of(&["L", "R", "C"]);
    Some(())
}

pub(super) fn runway(s: &str) -> Option<&str> {
    token_after(s, "OFF ", runway_token)
}

pub(super) fn via(s: &str) -> Option<&str> {
    token_after(s, "VIA ", |c| c.run(2, usize::MAX, alnum).map(drop))
}

pub(super) fn squawk(s: &str) -> Option<&str> {
    token_after(s, "SQUAWK ", |c| {
        c.exactly(4, |d| ('0'..='7').contains(&d)).map(drop)
    })
}

fn frequency_token(c: &mut Cursor<'_>) -> Option<()> {
    c.exactly(3, digit)?;
    c.lit(".")?;
    c.run(1, 3, digit).map(drop)
}

pub(super) fn frequency(s: &str) -> Option<&str> {
    search(s, |mut c| {
        if !c.at_boundary() {
            return None;
        }
        if c.one_of(&["NEXT", "AIRBORNE", "DEP"])? == "DEP" {
            c.eat("ARTURE");
        }
        c.lit(" FREQ ")?;
        let start = c.pos();
        frequency_token(&mut c)?;
        c.at_boundary().then(|| &s[start..c.pos()])
    })
}

pub(super) fn atis_letter(s: &str) -> Option<&str> {
    token_after(s, "ATIS ", |c| c.exactly(1, upper).map(drop))
}

pub(super) fn ctot(s: &str) -> Option<&str> {
    token_after(s, "CTOT ", |c| c.hhmm().map(drop))
}

pub(super) fn tsat(s: &str) -> Option<&str> {
    token_after(s, "TSAT ", |c| c.hhmm().map(drop))
}

/// `FL350`, `5000FT`, `5000 FEET`.
fn level_token(c: &mut Cursor<'_>) -> Option<()> {
    let mut k = *c;
    if k.lit("FL").is_some() && k.exactly(3, digit).is_some() && k.at_boundary() {
        *c = k;
        return Some(());
    }
    c.run(3, 5, digit)?;
    c.eat(" ");
    c.one_of(&["FT", "FEET"]).map(drop)
}

/// The cleared or initial altitude, by the first wording that holds one.
pub(super) fn altitude(s: &str) -> Option<&str> {
    token_after(s, "MNTN ", |c| {
        c.lit("F")?;
        c.exactly(3, digit).map(drop)
    })
    .or_else(|| {
        token_after(s, "CLRD ", |c| {
            c.lit("FL")?;
            c.exactly(3, digit).map(drop)
        })
    })
    .or_else(|| {
        after_word(s, "INITIAL CLIMB ", |mut c| {
            c.eat("ALTITUDE ");
            level(s, c)
        })
    })
    .or_else(|| after_word(s, "CLIMB TO ", |c| level(s, c)))
    .or_else(|| {
        token_after(s, "ALT ", |c| {
            c.run(3, 5, digit)?;
            c.eat(" ");
            c.one_of(&["FT", "FEET"]).map(drop)
        })
    })
    .or_else(|| {
        after_word(s, "OFF ", |mut c| {
            runway_token(&mut c)?;
            c.lit(" ")?;
            let start = c.pos();
            c.run(3, 5, digit)?;
            c.lit(" FT")?;
            c.at_boundary().then(|| &s[start..c.pos()])
        })
    })
}

fn level<'a>(s: &'a str, mut c: Cursor<'a>) -> Option<&'a str> {
    let start = c.pos();
    level_token(&mut c)?;
    c.at_boundary().then(|| &s[start..c.pos()])
}

/// `FM <entry>/<hhmm> MNTN F<level> M<mach>`: the time, level and Mach.
pub(super) fn entry(s: &str) -> Option<(&str, &str, &str)> {
    after_word(s, "FM ", |mut c| {
        c.run(1, usize::MAX, alnum)?;
        c.lit("/")?;
        let time = c.hhmm()?;
        c.lit(" MNTN F")?;
        let level = c.exactly(3, digit)?;
        c.lit(" M")?;
        let mach = c.exactly(3, digit)?;
        c.at_boundary().then_some((time, level, mach))
    })
}

/// A track letter or word, ending where `fits` says a track may end.
fn track<'a>(c: &mut Cursor<'a>, fits: impl Fn(&Cursor<'a>) -> bool) -> Option<&'a str> {
    let mut k = *c;
    if let Some(l) = k.exactly(1, upper)
        && fits(&k)
    {
        *c = k;
        return Some(l);
    }
    NAT_WORDS.into_iter().find_map(|w| {
        let mut k = *c;
        k.lit(w)?;
        fits(&k).then(|| {
            *c = k;
            w
        })
    })
}

pub(super) fn nat(s: &str) -> Option<&str> {
    after_word(s, "NAT ", |mut c| track(&mut c, Cursor::at_boundary))
}

/// The route of `VIA <entry> RANDOM ROUTE|NAT <track> <route> FM <fix>/`.
pub(super) fn route(s: &str) -> Option<&str> {
    after_word(s, "VIA ", |mut c| {
        c.run(1, usize::MAX, alnum)?;
        c.lit(" ")?;
        if !c.eat("RANDOM ROUTE") {
            c.lit("NAT ")?;
            track(&mut c, |k| k.peek() == Some(' '))?;
        }
        c.lit(" ")?;
        let start = c.pos();
        let rest = c.rest();
        let line = &rest[..rest.find('\n').unwrap_or(rest.len())];
        search(line, |k| {
            let i = k.pos();
            let mut k = c;
            k.lit(&line[..i])?;
            k.lit(" FM ")?;
            k.run(1, usize::MAX, alnum)?;
            k.lit("/")?;
            Some(&s[start..start + i])
        })
    })
}

/// What follows `ATC/`, up to a reclearance or the end of message.
pub(super) fn atc_remarks(s: &str) -> Option<&str> {
    let rest = after_word(s, "ATC/", |c| Some(c.rest()))?;
    let end = search(rest, |c| {
        let r = c.rest();
        let reclearance = r
            .strip_prefix(" RECLEARANCE ")
            .is_some_and(|n| n.starts_with(|d: char| d.is_ascii_digit()));
        (reclearance || r.starts_with(" END OF MESSAGE")).then_some(c.pos())
    });
    Some(end.map_or(rest, |e| &rest[..e]))
}

pub(super) fn reclearance(s: &str) -> Option<&str> {
    token_after(s, "RECLEARANCE ", |c| c.run(1, usize::MAX, digit).map(drop))
}

pub(super) fn end_of_message(s: &str) -> bool {
    has_word(s, "END OF MESSAGE")
}

pub(super) fn hhmmss(s: &str) -> bool {
    s.len() == 6
        && s.is_ascii()
        && is_hhmm(&s[..4])
        && (b'0'..=b'5').contains(&s.as_bytes()[4])
        && s.as_bytes()[5].is_ascii_digit()
}

pub(super) fn icao_hex(s: &str) -> bool {
    s.len() == 6
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
}
