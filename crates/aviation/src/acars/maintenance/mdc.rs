//! Bombardier CRJ MDC pages, with and without their header.
//!
//! ## Bombardier MDC
//!
//! ## Headerless MDC pages

use super::text::{alnum_dash, not_newline, not_space, trimmed, word_up_to_spaces};
use super::{Fault, MaintenanceReport, Parameter, lines, month_number, num, title_case, utc_epoch};
use crate::acars::scan::{Cursor, digit, upper};

/// The longest line read for wide spacing, far past a page's width: finding where the spacing
/// starts is quadratic in a run of spaces.
const MOST_LINE: usize = 256;

/// `PAGE 00001`: the page.
fn mdc_page(line: &str) -> Option<&str> {
    let mut c = Cursor::new(line);
    c.lit("PAGE ")?;
    let page = c.run(1, usize::MAX, digit)?;
    c.only_spaces_left().then_some(page)
}

/// `1-2`: the page of a dashed page number.
fn mdc_dashed_page(line: &str) -> Option<&str> {
    let mut c = Cursor::new(line);
    let page = c.run(1, 3, digit)?;
    c.lit("-")?;
    c.run(1, 4, digit)?;
    c.only_spaces_left().then_some(page)
}

/// Whether a line of the text starts, after whitespace, with the fault table title.
fn has_fault_table(text: &str) -> bool {
    text.split('\n')
        .any(|line| line.trim_start().starts_with("ATA/LRU/STATUS"))
}

/// `MDC REPORT: ENGINE TREND`: the title.
fn mdc_title(line: &str) -> Option<&str> {
    let mut c = Cursor::new(line);
    c.lit("MDC REPORT:")?;
    trimmed(c)
}

/// `DATE: 30Nov2026` and the other header lines: key and value.
fn mdc_key_value(line: &str) -> Option<(&str, &str)> {
    const KEYS: [&str; 6] = [
        "WRITE OPTION",
        "FILENAME",
        "TIME",
        "DATE",
        "MDC APPLICATION PN",
        "MDC TABLES PN",
    ];
    let mut c = Cursor::new(line);
    let key = c.one_of(&KEYS)?;
    c.lit(":")?;
    Some((key, trimmed(c)?))
}

/// `[A-Z0-9)]`, the last character of a parameter name.
fn name_end(c: char) -> bool {
    c.is_ascii_uppercase() || c.is_ascii_digit() || c == ')'
}

/// `L N1      82.1 %`: name, value and unit.
fn mdc_param(line: &str) -> Option<(&str, &str, Option<&str>)> {
    let mut c = Cursor::new(line);
    c.skip_spaces();
    let start = c;
    c.exactly(1, upper)?;
    c.lazy(
        0,
        usize::MAX,
        |c| c.is_ascii_uppercase() || c.is_ascii_digit() || " /().+,-".contains(c),
        |_, mut t| {
            t.exactly(1, name_end)?;
            let name = t.since(start.pos());
            t.run(2, usize::MAX, char::is_whitespace)?;
            let value_start = t;
            t.eat("-");
            t.run(1, usize::MAX, digit)?;
            t.maybe(|t| {
                t.lit(".")?;
                t.run(1, usize::MAX, digit)
            });
            let value = t.since(value_start.pos());
            let unit = t.maybe(|t| {
                t.spaces()?;
                let start = *t;
                if !t.eat("%") {
                    t.exactly(1, upper)?;
                    t.run(0, usize::MAX, |c| c.is_ascii_uppercase() || c == '/');
                }
                let unit = t.since(start.pos());
                t.only_spaces_left().then_some(unit)
            });
            (unit.is_some() || t.only_spaces_left()).then_some((name, value, unit))
        },
    )
}

/// `ATA33-42 NAVIGATION LIGHTS`: chapter, section and system.
fn mdc_ata(line: &str) -> Option<[&str; 3]> {
    let mut c = Cursor::new(line);
    c.skip_spaces();
    c.lit("ATA")?;
    c.run(0, 1, char::is_whitespace)?;
    let chapter = c.exactly(2, digit)?;
    c.lit("-")?;
    let section = c.exactly(2, digit)?;
    c.spaces()?;
    Some([chapter, section, word_up_to_spaces(c)?])
}

/// `30Nov2026`, a fault date.
fn mdc_date_token<'a>(c: &mut Cursor<'a>) -> Option<&'a str> {
    c.maybe(|c| {
        let start = *c;
        c.exactly(2, digit)?;
        c.exactly(3, |c| c.is_ascii_alphabetic())?;
        c.exactly(4, digit)?;
        Some(c.since(start.pos()))
    })
}

/// `12:34`, a fault time.
fn mdc_time_token<'a>(c: &mut Cursor<'a>) -> Option<&'a str> {
    c.maybe(|c| {
        let start = *c;
        c.exactly(2, digit)?;
        c.lit(":")?;
        c.exactly(2, digit)?;
        Some(c.since(start.pos()))
    })
}

/// An indented line and what may follow its text after wide spacing: `^\s+(\S.*?)` and then
/// `tail`. `None` for a line longer than [`MOST_LINE`].
fn indented<'a, T>(
    line: &'a str,
    mut tail: impl FnMut(Cursor<'a>) -> Option<T>,
) -> Option<(&'a str, T)> {
    if line.len() > MOST_LINE {
        return None;
    }
    let mut c = Cursor::new(line);
    c.spaces()?;
    if !c.peek().is_some_and(not_space) {
        return None;
    }
    c.lazy(1, usize::MAX, not_newline, |text, t| {
        tail(t).map(|found| (text, found))
    })
}

/// `\s{2,}[A-Z0-9-]+`, an LRU's part.
fn lru_part(mut c: Cursor<'_>) -> Option<Cursor<'_>> {
    c.run(2, usize::MAX, char::is_whitespace)?;
    c.run(1, usize::MAX, alnum_dash)?;
    Some(c)
}

/// `\s+` and the date at the end of the line.
fn date_at_end(mut c: Cursor<'_>) -> Option<&str> {
    c.spaces()?;
    let date = mdc_date_token(&mut c)?;
    c.only_spaces_left().then_some(date)
}

/// `  R SEC NAV LT       DS26   30Nov2026`: the LRU and, when sent, its date.
fn mdc_lru(line: &str) -> Option<(&str, Option<&str>)> {
    indented(line, |t| {
        lru_part(t).into_iter().chain([t]).find_map(|c| {
            date_at_end(c)
                .map(Some)
                .or_else(|| c.only_spaces_left().then_some(None))
        })
    })
}

/// An LRU line with its part and date both sent.
fn mdc_fault_lru(line: &str) -> Option<(&str, Option<&str>)> {
    indented(line, |t| date_at_end(lru_part(t)?).map(Some))
}

/// `\s{2,}` and the leg and time at the end of the line.
fn leg_time_at_end(mut c: Cursor<'_>) -> Option<&str> {
    c.run(2, usize::MAX, char::is_whitespace)?;
    c.run(4, 5, digit)?;
    c.spaces()?;
    let time = mdc_time_token(&mut c)?;
    c.only_spaces_left().then_some(time)
}

/// `  FAILED/WIRING      1234  12:34`: the status and, when sent, its time.
fn mdc_status(line: &str) -> Option<(&str, Option<&str>)> {
    indented(line, |t| {
        leg_time_at_end(t)
            .map(Some)
            .or_else(|| t.only_spaces_left().then_some(None))
    })
}

/// A status line with its leg and time sent.
fn mdc_fault_status(line: &str) -> Option<(&str, Option<&str>)> {
    indented(line, |t| leg_time_at_end(t).map(Some))
}

/// `30Nov2026` as a whole: day, month and year.
fn mdc_date(d: &str) -> Option<[&str; 3]> {
    let mut c = Cursor::new(d);
    let day = c.exactly(2, digit)?;
    let month = c.exactly(3, |c| c.is_ascii_alphabetic())?;
    let year = c.exactly(4, digit)?;
    c.at_end().then_some([day, month, year])
}

/// Only dashes and whitespace, and at least one of them.
fn is_rule(line: &str) -> bool {
    !line.is_empty() && line.chars().all(|c| c == '-' || c.is_whitespace())
}

/// A rule, or a table title line.
fn is_mdc_skip(line: &str) -> bool {
    let titled = line.trim_start();
    is_rule(line)
        || titled.starts_with("ATA/LRU")
        || titled.starts_with("FAULT MESSAGE/")
        || titled
            .strip_prefix("PARAMETER")
            .is_some_and(|rest| rest.starts_with(char::is_whitespace))
}

pub(super) fn parse_mdc(text: &str) -> Option<MaintenanceReport> {
    let ls = lines(text);
    let mut i = 0;
    let dashed = mdc_page(ls[0]).is_none() && mdc_dashed_page(ls[0]).is_some();
    if dashed && !has_fault_table(text) {
        return None;
    }
    let page = mdc_page(ls[0])
        .or_else(|| mdc_dashed_page(ls[0]))
        .and_then(num::<u32>);
    if page.is_some() {
        i += 1;
    }
    let title = ls.get(i).and_then(|l| mdc_title(l)).map(str::to_string);
    let title = title.filter(|t| !t.is_empty());
    if title.is_none() && page.is_none_or(|p| p <= 1) {
        return None;
    }
    if title.is_some() {
        i += 1;
    }
    let mut r = MaintenanceReport::new("mdc", title.clone().unwrap_or_default());
    r.name = Some(match &title {
        Some(t) => format!("MDC {}", title_case(t)),
        None => "MDC Report".to_string(),
    });
    r.part = page;
    let (mut date, mut time) = (None, None);
    while i < ls.len() {
        let Some((key, value)) = mdc_key_value(ls[i]) else {
            break;
        };
        match key {
            "DATE" => date = Some(value.to_string()),
            "TIME" => time = Some(value.to_string()),
            _ => {}
        }
        i += 1;
    }
    if let (Some(d), Some(t)) = (date.as_deref().and_then(mdc_date), time) {
        let parts: Vec<&str> = t.split(':').collect();
        let tp: Vec<u32> = parts.iter().filter_map(|p| num(p)).collect();
        if parts.len() == 2 && tp.len() == 2 {
            r.timestamp = month_number(d[1])
                .and_then(|m| utc_epoch(num(d[2])?, m, num(d[0])?, tp[0], tp[1], 0));
        }
    }
    let cut = !text.trim_end_matches([' ', '\t']).ends_with(['\r', '\n']) && ls.len() > i;
    let end = if cut { ls.len() - 1 } else { ls.len() };
    let mut fault_line = 0;
    let mut in_diag = false;
    for line in &ls[i..end] {
        if line.trim().is_empty() {
            continue;
        }
        if let Some([chapter, section, system]) = mdc_ata(line) {
            r.faults.push(Fault {
                kind: "fault",
                ata_chapter: Some(chapter.to_string()),
                ata: Some(format!("{chapter}-{section}")),
                system: Some(system.to_string()),
                ..Default::default()
            });
            fault_line = 1;
            in_diag = false;
            continue;
        }
        if line.starts_with("LEG:") {
            continue;
        }
        if let Some(f) = r.faults.last_mut() {
            if let Some(eq) = line.trim().strip_prefix("Equation ID:") {
                f.code = eq.split_whitespace().next().map(str::to_string);
                in_diag = true;
                continue;
            }
            if in_diag {
                continue;
            }
            match fault_line {
                1 => {
                    if let Some((lru, date)) = mdc_lru(line) {
                        f.lru = Some(lru.to_string());
                        f.date = date.map(str::to_string);
                    }
                }
                2 => {
                    if let Some((status, time)) = mdc_status(line) {
                        f.status = Some(status.to_string());
                        f.time = time.map(str::to_string);
                    }
                }
                3 => f.description = Some(line.trim().to_string()),
                _ => {}
            }
            fault_line += 1;
            continue;
        }
        if is_mdc_skip(line) {
            continue;
        }
        if let Some((name, value, unit)) = mdc_param(line) {
            let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
            r.param(&name, num(value), unit);
        }
    }
    Some(r)
}

/// A line laid out as `NAME   value`, the value numeric or not.
fn is_column_line(line: &str) -> bool {
    let mut c = Cursor::new(line);
    c.skip_spaces();
    c.exactly(1, upper).is_some()
        && c.lazy(
            0,
            usize::MAX,
            |c| c.is_ascii_uppercase() || c.is_ascii_digit() || " /().+,=-".contains(c),
            |_, mut t| {
                t.exactly(1, name_end)?;
                t.run(2, usize::MAX, char::is_whitespace)?;
                t.exactly(1, not_space)
            },
        )
        .is_some()
}

/// `LEG:05651  DATE:01DEC26 TIME:00:00`: the leg.
fn mdc_leg_line(line: &str) -> Option<&str> {
    let mut c = Cursor::new(line);
    c.lit("LEG:")?;
    c.skip_spaces();
    let leg = c.run(1, usize::MAX, digit)?;
    trimmed(c)?;
    Some(leg)
}

/// A name that starts with an engine or wheel side and a space (`L N1`, `RA FLEX`).
fn starts_with_side(s: &str) -> bool {
    const SIDES: [&str; 11] = [
        "L", "R", "LA", "RA", "LB", "RB", "LOB", "LIB", "ROB", "RIB", "APU",
    ];
    let s = s.trim_start();
    SIDES.iter().any(|side| {
        s.strip_prefix(side)
            .is_some_and(|rest| rest.starts_with(' '))
    })
}

/// Three or more dashes and only whitespace after them.
fn is_dashes(line: &str) -> bool {
    let mut c = Cursor::new(line);
    c.run(3, usize::MAX, |c| c == '-').is_some() && c.only_spaces_left()
}

/// The later ACARS blocks of a long MDC parameter page (SYSTEM PARAMETERS,
/// ENGINE TREND, engine exceedance), sent without the page header. They have
/// no preamble, so the caller tries this last. Read when at least 80% of the
/// lines are laid out as `NAME   value` (numeric or not) and either four or
/// more such lines after the first, three of them numeric with a unit, or
/// three or more numeric lines named for an engine or wheel side (`L N1`,
/// `RA FLEX DELTA 4`), two of them with a unit; or two with units when every
/// line is laid out that way; or four such lines without units (FLEX DELTA
/// counters). A `LEG:05651  DATE:01DEC26 TIME:00:00` line and the dashes
/// under it count as part of the page. Same rules as acars-decoder-typescript
/// `parseMdcContinuation`.
pub fn parse_mdc_continuation(text: &str) -> Option<MaintenanceReport> {
    parse_mdc_parameter_continuation(text).or_else(|| parse_mdc_fault_continuation(text))
}

pub(super) fn parse_mdc_parameter_continuation(text: &str) -> Option<MaintenanceReport> {
    let ls = lines(text);
    let first = ls.first()?;
    let whole_first = mdc_leg_line(first).is_some()
        || ((mdc_param(first).is_some() || is_column_line(first)) && starts_with_side(first));
    let start = usize::from(!whole_first);
    let cut = !text.trim_end_matches([' ', '\t']).ends_with(['\r', '\n']);
    let end = if cut { ls.len() - 1 } else { ls.len() };
    let mut r = MaintenanceReport::new("mdc", "");
    r.name = Some("MDC Report (continued)".to_string());
    let (mut count, mut columns) = (0usize, 0usize);
    for line in ls.get(start..end)? {
        if line.trim().is_empty() || is_dashes(line) {
            continue;
        }
        if let Some(leg) = mdc_leg_line(line) {
            r.leg = Some(leg.to_string());
            continue;
        }
        count += 1;
        if is_column_line(line) {
            columns += 1;
        }
        if let Some((name, value, unit)) = mdc_param(line) {
            r.param(
                &name.split_whitespace().collect::<Vec<_>>().join(" "),
                num(value),
                unit,
            );
        }
    }
    let with_unit = r.parameters.iter().filter(|p| p.unit.is_some()).count();
    let sided: Vec<&Parameter> = r
        .parameters
        .iter()
        .filter(|p| starts_with_side(&p.name) && !p.name.starts_with("APU "))
        .collect();
    let sided_with_unit = sided.iter().filter(|p| p.unit.is_some()).count();
    let laid_out = columns > 0 && columns * 10 >= count * 8;
    let general = with_unit >= 3 && columns >= 4;
    let engine_sides =
        (sided_with_unit >= 2 && (sided.len() >= 3 || columns == count)) || sided.len() >= 4;
    (laid_out && (general || engine_sides)).then_some(r)
}

/// `INTERMITNT: 3`.
fn is_intermittent(line: &str) -> bool {
    let mut c = Cursor::new(line);
    c.skip_spaces();
    c.lit("INTERMITNT:").is_some() && {
        c.skip_spaces();
        c.run(1, usize::MAX, digit).is_some()
    }
}

/// `Equation ID: B1-007838`: the code.
fn mdc_equation(line: &str) -> Option<&str> {
    let mut c = Cursor::new(line);
    c.skip_spaces();
    c.lit("Equation ID:")?;
    c.skip_spaces();
    let code = c.run(1, usize::MAX, not_space)?;
    c.only_spaces_left().then_some(code)
}

/// Whether the text after the first `\n` of `rest` is only whitespace: a regex `.*\s*$`.
fn rest_of_line_ends_text(rest: &str) -> bool {
    rest.find('\n')
        .is_none_or(|i| rest[i..].chars().all(char::is_whitespace))
}

/// A diagnostic or fault table title line.
fn is_diag_title(line: &str) -> bool {
    let mut c = Cursor::new(line);
    c.skip_spaces();
    let rest = c.rest();
    let alone = |title: &str| {
        rest.strip_prefix(title)
            .is_some_and(|r| r.chars().all(char::is_whitespace))
    };
    let open = |title: &str| rest.strip_prefix(title).is_some_and(rest_of_line_ends_text);
    alone("LRU DIAGNOSTIC DATA")
        || alone("DATA USED TO DETERMINE MESSAGE")
        || open("ATA/LRU/STATUS/")
        || open("FAULT MESSAGE/STORAGE")
        || (c.lit("LRU NAME").is_some()
            && c.spaces().is_some()
            && c.lit("DATA").is_some()
            && c.only_spaces_left())
}

/// `  252   AIRCRAFT DISCR L     084001`, a diagnostic data row.
fn is_diag_row(line: &str) -> bool {
    let mut c = Cursor::new(line);
    c.spaces().is_some()
        && c.exactly(3, digit).is_some()
        && c.run(0, 1, upper).is_some()
        && c.spaces().is_some()
        && c.exactly(1, not_space).is_some()
        && c.lazy(0, usize::MAX, not_newline, |_, mut t| {
            t.run(2, usize::MAX, char::is_whitespace)?;
            t.exactly(6, |c| c.is_ascii_digit() || ('A'..='F').contains(&c))?;
            t.only_spaces_left().then_some(())
        })
        .is_some()
}

/// An ATA line cut at its start (`TA33-42 NAVIGATION LIGHTS`, `-42 NAVIGATION LIGHTS`): the
/// system.
fn mdc_cut_ata(line: &str) -> Option<&str> {
    let mut c = Cursor::new(line);
    c.maybe(|c| {
        c.eat("A");
        c.lit("TA")?;
        c.eat(" ");
        Some(())
    });
    c.run(0, 2, digit)?;
    c.lit("-")?;
    c.exactly(2, digit)?;
    c.spaces()?;
    let start = c;
    c.exactly(1, upper)?;
    c.lazy(
        0,
        usize::MAX,
        |c| c.is_ascii_uppercase() || c.is_ascii_digit() || " /().,&-".contains(c),
        |_, t| t.only_spaces_left().then(|| t.since(start.pos())),
    )
}

/// The later ACARS blocks of a Bombardier MDC fault page (fault history,
/// current faults), sent without the page header. Faults are read as on a
/// whole page; one that started in the previous block keeps only what this
/// block shows. Only read with two or more lines that only MDC fault pages
/// carry (ATA, LRU with date, status with leg and time, INTERMITNT, Equation
/// ID, diagnostic titles; every two diagnostic rows count as one, up to two),
/// and at least 60% of the lines recognised. Same rules as
/// acars-decoder-typescript `parseMdcFaultContinuation`.
pub(super) fn parse_mdc_fault_continuation(text: &str) -> Option<MaintenanceReport> {
    let ls = lines(text);
    let strong = |line: &str| {
        mdc_ata(line).is_some()
            || is_intermittent(line)
            || mdc_equation(line).is_some()
            || is_diag_title(line)
    };
    let first = *ls.first()?;
    let start = usize::from(!strong(first));
    let cut = !text.trim_end_matches([' ', '\t']).ends_with(['\r', '\n']);
    let end = if cut { ls.len() - 1 } else { ls.len() };
    let mut faults: Vec<Fault> = Vec::new();
    let mut fault_line = 0u8;
    if start == 1
        && let Some(system) = mdc_cut_ata(first)
    {
        faults.push(Fault {
            kind: "fault",
            system: Some(system.to_string()),
            ..Default::default()
        });
        fault_line = 1;
    }
    let (mut in_diag, mut count, mut known, mut marks, mut diag_rows) =
        (false, 0usize, 0usize, 0usize, 0usize);
    let body = ls.get(start..end)?;
    for (i, line) in body.iter().enumerate() {
        let line = *line;
        if line.trim().is_empty() || is_rule(line) {
            continue;
        }
        count += 1;
        if let Some([chapter, section, system]) = mdc_ata(line) {
            faults.push(Fault {
                kind: "fault",
                ata_chapter: Some(chapter.to_string()),
                ata: Some(format!("{chapter}-{section}")),
                system: Some(system.to_string()),
                ..Default::default()
            });
            fault_line = 1;
            in_diag = false;
            known += 1;
            marks += 1;
            continue;
        }
        if is_diag_title(line) {
            if line.contains("LRU") || line.contains("DATA USED") {
                in_diag = true;
            }
            known += 1;
            marks += 1;
            continue;
        }
        if let Some(code) = mdc_equation(line) {
            orphan(&mut faults).code = Some(code.to_string());
            in_diag = true;
            fault_line = 0;
            known += 1;
            marks += 1;
            continue;
        }
        if is_intermittent(line) {
            orphan(&mut faults);
            fault_line = 0;
            known += 1;
            marks += 1;
            continue;
        }
        if is_diag_row(line) && (in_diag || fault_line == 0) {
            diag_rows += 1;
            known += 1;
            continue;
        }
        if in_diag {
            continue;
        }
        let dated = mdc_fault_lru(line);
        let is_dated = dated.is_some();
        let lru = dated.or_else(|| (fault_line == 1).then(|| mdc_lru(line)).flatten());
        if let Some((lru, date)) = lru.filter(|_| fault_line == 1 || faults.is_empty()) {
            let f = orphan(&mut faults);
            f.lru = Some(lru.to_string());
            f.date = date.map(str::to_string);
            fault_line = 2;
            known += 1;
            marks += usize::from(is_dated);
            continue;
        }
        let timed = mdc_fault_status(line);
        let is_timed = timed.is_some();
        let status = timed.or_else(|| (fault_line == 2).then(|| mdc_status(line)).flatten());
        if let Some((status, time)) = status.filter(|_| fault_line <= 2) {
            let f = orphan(&mut faults);
            f.status = Some(status.to_string());
            f.time = time.map(str::to_string);
            fault_line = 3;
            known += 1;
            marks += usize::from(is_timed);
            continue;
        }
        let next = body[i + 1..]
            .iter()
            .chain(ls.get(end..).unwrap_or_default())
            .find(|l| !l.trim().is_empty())
            .copied()
            .unwrap_or("");
        let indented = line.starts_with([' ', '\t']) && !line.trim().is_empty();
        if indented && (fault_line == 3 || (fault_line == 0 && is_intermittent(next))) {
            let f = orphan(&mut faults);
            if f.description.is_none() {
                f.description = Some(line.trim().to_string());
                fault_line = 4;
                known += 1;
            }
        }
    }
    marks += (diag_rows / 2).min(2);
    if marks < 2 || known * 10 < count * 6 {
        return None;
    }
    let mut r = MaintenanceReport::new("mdc", "");
    r.name = Some("MDC Report (continued)".to_string());
    r.faults = faults;
    Some(r)
}

/// The fault a continuation line belongs to: the last one, or a new one when the block starts
/// mid-fault.
fn orphan(faults: &mut Vec<Fault>) -> &mut Fault {
    if faults.is_empty() {
        faults.push(Fault {
            kind: "fault",
            ..Default::default()
        });
    }
    let last = faults.len() - 1;
    &mut faults[last]
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    const RUN: usize = 4 << 20;

    #[test]
    fn a_fault_table_is_found_past_blank_lines() {
        assert!(has_fault_table("1-2\r\n\n \n  ATA/LRU/STATUS"));
        assert!(!has_fault_table("1-2\nNO ATA/LRU/STATUS"));
    }

    #[test]
    fn long_runs_of_whitespace_are_read_in_linear_time() {
        let page = format!("1-2{}", "\n".repeat(RUN));
        let line = format!("  A{}B", " ".repeat(RUN));
        let started = Instant::now();
        assert!(parse_mdc(&page).is_none());
        assert_eq!(mdc_lru(&line), None);
        assert_eq!(mdc_fault_lru(&line), None);
        assert_eq!(mdc_status(&line), None);
        assert_eq!(mdc_fault_status(&line), None);
        assert!(started.elapsed() < Duration::from_secs(20));
    }
}
