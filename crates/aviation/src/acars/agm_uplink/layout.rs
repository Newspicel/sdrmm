//! The text layouts of AGM uplinks, read by hand: each function matches what one of xng's
//! patterns matches, leftmost first.

use crate::acars::scan::{Cursor, after_word, alnum, digit, has_word, search, upper};

fn breaks(c: &mut Cursor<'_>) -> Option<()> {
    let mut seen = false;
    loop {
        let mut k = *c;
        k.eat("\r");
        if k.lit("\n").is_none() {
            break;
        }
        k.eat("\t");
        *c = k;
        seen = true;
    }
    seen.then_some(())
}

pub(super) struct Envelope<'a> {
    pub address: &'a str,
    pub sent: &'a str,
    pub an: &'a str,
    pub end: usize,
}

/// `.SYDAXQF 080557`, `AGM`, `AN <fields>` and the `-` that opens the body.
pub(super) fn envelope(text: &str) -> Option<Envelope<'_>> {
    let mut c = Cursor::new(text);
    c.lit(".")?;
    let address = c.exactly(7, alnum)?;
    c.lit(" ")?;
    let sent = c.exactly(6, digit)?;
    c.run(0, usize::MAX, |s| s == ' ');
    breaks(&mut c)?;
    c.lit("AGM")?;
    c.run(0, usize::MAX, |s| s == ' ');
    breaks(&mut c)?;
    c.lit("AN ")?;
    let an = c.run(0, usize::MAX, |s| s != '\r' && s != '\n')?;
    breaks(&mut c)?;
    c.lit("-")?;
    Some(Envelope {
        address,
        sent,
        an,
        end: c.pos(),
    })
}

pub(super) fn registration(s: &str) -> bool {
    let mut c = Cursor::new(s);
    c.run(3, 8, |x| alnum(x) || x == '-').is_some() && c.at_end()
}

/// `--- END OF MESSAGE ---`.
pub(super) fn dashed_end_of_message(s: &str) -> bool {
    let mut c = Cursor::new(s);
    if c.run(1, usize::MAX, |x| x == '-').is_none() {
        return false;
    }
    c.skip_spaces();
    if !c.eat("END OF MESSAGE") {
        return false;
    }
    c.skip_spaces();
    c.run(1, usize::MAX, |x| x == '-').is_some() && c.at_end()
}

pub(super) fn atis_marker(s: &str) -> bool {
    matches!(s, "" | "/" | "ATIS")
}

pub(super) fn repeated_zulu(s: &str) -> bool {
    let mut c = Cursor::new(s);
    c.exactly(4, digit).is_some() && c.eat("Z") && c.at_end()
}

/// `ATIS YSSY N   080527`.
pub(super) fn repeated_atis(s: &str) -> bool {
    let mut c = Cursor::new(s);
    c.lit("ATIS ").is_some()
        && c.exactly(4, upper).is_some()
        && c.lit(" ").is_some()
        && c.exactly(1, upper).is_some()
        && c.spaces().is_some()
        && c.exactly(6, digit).is_some()
        && c.at_end()
}

/// A SID designator, `AVNEX5` or `DOSEL1A`.
pub(super) fn sid(s: &str) -> bool {
    let mut c = Cursor::new(s);
    if c.run(2, 5, upper).is_none() || c.exactly(1, digit).is_none() {
        return false;
    }
    c.exactly(1, upper);
    c.at_end()
}

/// `... PDC 080515` ending a line: the `ddhhmm` it was issued.
pub(super) fn au_pdc_line(s: &str) -> Option<&str> {
    let head = s.len().checked_sub(10)?;
    let tail = s.get(head..)?;
    let mut c = Cursor::new(tail);
    c.lit("PDC ")?;
    let issued = c.exactly(6, digit)?;
    let opens = head == 0
        || s[..head]
            .chars()
            .next_back()
            .is_some_and(|p| p.is_whitespace() || p == '/');
    opens.then_some(issued)
}

/// `QF1234 A320 YPPH 0600`: flight, type, departure and off-blocks time.
pub(super) fn au_flight_line(s: &str) -> Option<[&str; 4]> {
    let mut c = Cursor::new(s);
    let flight = c.run(3, 8, alnum)?;
    c.lit(" ")?;
    let kind = c.run(2, 4, alnum)?;
    c.lit(" ")?;
    let departure = c.exactly(4, upper)?;
    c.lit(" ")?;
    let time = c.hhmm()?;
    c.at_end().then_some([flight, kind, departure, time])
}

pub(super) struct Cleared<'a> {
    pub destination: &'a str,
    pub runway: Option<&'a str>,
    pub name: &'a str,
    pub designator: &'a str,
}

/// `CLEARED TO YANG VIA [16L ]AVNEX FIVE DEP: AVNEX5`.
pub(super) fn au_cleared(s: &str) -> Option<Cleared<'_>> {
    after_word(s, "CLEARED TO ", |mut c| {
        let destination = c.exactly(4, upper)?;
        c.lit(" VIA ")?;
        let mut with_runway = c;
        let runway = with_runway.exactly(2, digit).and_then(|_| {
            let start = c.pos();
            with_runway.one_of(&["L", "R", "C"]);
            with_runway.lit(" ")?;
            Some(&s[start..with_runway.pos() - 1])
        });
        let tries = runway.map(|r| (with_runway, Some(r))).into_iter();
        tries.chain([(c, None)]).find_map(|(start, runway)| {
            let (name, designator) = sid_after(start)?;
            Some(Cleared {
                destination,
                runway,
                name,
                designator,
            })
        })
    })
}

/// The shortest name up to ` DEP: <designator>`, on one line.
fn sid_after(start: Cursor<'_>) -> Option<(&str, &str)> {
    let rest = start.rest();
    let line = &rest[..rest.find('\n').unwrap_or(rest.len())];
    search(line, |k| {
        let i = k.pos();
        if i == 0 {
            return None;
        }
        let mut c = start;
        c.lit(&line[..i])?;
        c.lit(" DEP:")?;
        c.eat(" ");
        let designator = c.run(1, usize::MAX, alnum)?;
        c.at_boundary().then_some((&line[..i], designator))
    })
}

pub(super) fn au_route_stop(s: &str) -> bool {
    ["CLIMB", "DEP FREQ", "SQUAWK", "-", "END OF"]
        .iter()
        .any(|p| s.starts_with(p))
}

/// The level of `CLIMB [VIA SID] TO: 5000`: feet, `FL` or `A` and three digits.
pub(super) fn au_climb(s: &str) -> Option<&str> {
    after_word(s, "CLIMB", |mut c| {
        c.eat(" VIA SID");
        c.lit(" TO")?;
        c.eat(":");
        c.eat(" ");
        let start = c.pos();
        let level = |mut k: Cursor<'_>, prefix: &str, min: usize, max: usize| {
            k.lit(prefix)?;
            k.run(min, max, digit)?;
            k.at_boundary().then_some(k.pos())
        };
        let end = level(c, "", 3, 5)
            .or_else(|| level(c, "FL", 3, 3))
            .or_else(|| level(c, "A", 3, 3))?;
        Some(&s[start..end])
    })
}

/// `<word>[:][ ]<token>` with the token ending on a word boundary.
fn labelled<'a>(
    s: &'a str,
    word: &str,
    token: impl Fn(&mut Cursor<'a>) -> Option<()>,
) -> Option<&'a str> {
    after_word(s, word, |mut c| {
        c.eat(":");
        c.eat(" ");
        let start = c.pos();
        token(&mut c)?;
        c.at_boundary().then(|| &s[start..c.pos()])
    })
}

fn frequency(c: &mut Cursor<'_>) -> Option<()> {
    c.exactly(3, digit)?;
    c.lit(".")?;
    c.run(1, 3, digit).map(drop)
}

fn octal(x: char) -> bool {
    ('0'..='7').contains(&x)
}

pub(super) fn au_dep_freq(s: &str) -> Option<&str> {
    labelled(s, "DEP FREQ", frequency)
}

pub(super) fn au_squawk(s: &str) -> Option<&str> {
    labelled(s, "SQUAWK", |c| c.exactly(4, octal).map(drop))
}

/// `AAL123 4521 KDFW`: callsign, squawk and departure.
pub(super) fn faa_flight_line(s: &str) -> Option<[&str; 3]> {
    let mut c = Cursor::new(s);
    let flight = c.run(3, 8, alnum)?;
    c.lit(" ")?;
    let squawk = c.exactly(4, octal)?;
    c.lit(" ")?;
    let departure = c.exactly(4, upper)?;
    c.at_end().then_some([flight, squawk, departure])
}

/// `B/B738/L P0610`: aircraft type and proposed time.
pub(super) fn faa_equipment(s: &str) -> Option<(&str, &str)> {
    let start = Cursor::new(s);
    let mut prefixed = start;
    let tries = (prefixed.exactly(1, upper).is_some() && prefixed.eat("/")).then_some(prefixed);
    tries.into_iter().chain([start]).find_map(|mut c| {
        let kind = c.run(2, 4, alnum)?;
        let mut k = c;
        if k.eat("/") && k.exactly(1, upper).is_some() {
            c = k;
        }
        c.lit(" P")?;
        let time = c.hhmm()?;
        c.at_end().then_some((kind, time))
    })
}

pub(super) fn faa_altitude(s: &str) -> bool {
    s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit())
}

pub(super) fn faa_route_stop(s: &str) -> bool {
    [
        "EDCT",
        "USE SID",
        "DEPARTURE RUNWAY",
        "DESTINATION",
        "CONTACT",
        "END OF MESSAGE",
        "CLIMB",
        "EXPECT",
        "DEP FREQ",
        "DEPARTURE FREQ",
    ]
    .iter()
    .any(|w| {
        let mut c = Cursor::new(s);
        c.eat(w) && c.at_boundary()
    })
}

fn word_token<'a>(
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

pub(super) fn faa_edct(s: &str) -> Option<&str> {
    word_token(s, "EDCT ", |c| c.hhmm().map(drop))
}

pub(super) fn faa_sid(s: &str) -> Option<&str> {
    word_token(s, "USE SID ", |c| c.run(1, usize::MAX, alnum).map(drop))
}

pub(super) fn faa_runway(s: &str) -> Option<&str> {
    word_token(s, "DEPARTURE RUNWAY ", |c| {
        c.exactly(2, digit)?;
        c.one_of(&["L", "R", "C"]);
        Some(())
    })
}

pub(super) fn faa_destination(s: &str) -> Option<&str> {
    word_token(s, "DESTINATION ", |c| c.exactly(4, upper).map(drop))
}

pub(super) fn faa_clearance_freq(s: &str) -> Option<&str> {
    word_token(s, "CLEARANCE DELIVERY ", frequency)
}

pub(super) fn faa_identifier(s: &str) -> Option<&str> {
    word_token(s, "IDENTIFIER ", |c| c.run(3, 6, alnum).map(drop))
}

pub(super) fn end_of_message(s: &str) -> bool {
    has_word(s, "END OF MESSAGE")
}

/// `/BJSATYA.A9 IV2 /BJSATYA.TI2/...`: address, label, code and the uplink.
pub(super) fn undelivered(s: &str) -> Option<[&str; 4]> {
    let mut c = Cursor::new(s);
    c.lit("/")?;
    let address = c.exactly(7, alnum)?;
    c.lit(".")?;
    let label = c.exactly(2, alnum)?;
    c.lit(" ")?;
    let code = c.exactly(3, alnum)?;
    c.lit(" ")?;
    let uplink = c.rest();
    c.lit("/")?;
    c.exactly(7, alnum)?;
    c.lit(".")?;
    Some([address, label, code, uplink])
}
