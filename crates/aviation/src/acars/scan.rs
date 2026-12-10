//! Hand-written text matchers for the free-text applications: a cursor that reads fixed
//! layouts left to right, and leftmost searches. Nothing is compiled or cached, so reading a
//! message holds no memory and takes no lock.

/// A regex `\w` character, for word boundaries.
pub(crate) fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || (!c.is_ascii() && unicode::is_word(c))
}

pub(crate) fn upper(c: char) -> bool {
    c.is_ascii_uppercase()
}

pub(crate) fn digit(c: char) -> bool {
    c.is_ascii_digit()
}

/// `[A-Z0-9]`.
pub(crate) fn alnum(c: char) -> bool {
    c.is_ascii_uppercase() || c.is_ascii_digit()
}

/// Whether `i` sits between a word and a non-word character, a regex `\b`.
pub(crate) fn boundary(s: &str, i: usize) -> bool {
    let before = s[..i].chars().next_back().is_some_and(is_word);
    let after = s[i..].chars().next().is_some_and(is_word);
    before != after
}

/// `hhmm` from 0000 to 2359.
pub(crate) fn is_hhmm(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 4
        && b.iter().all(u8::is_ascii_digit)
        && (b[0] < b'2' || (b[0] == b'2' && b[1] <= b'3'))
        && b[2] <= b'5'
}

/// Every character position of `s`, and its end.
fn positions(s: &str) -> impl Iterator<Item = usize> + '_ {
    s.char_indices().map(|(i, _)| i).chain([s.len()])
}

/// The first result of `f` tried at each position, leftmost first.
pub(crate) fn search<'a, T>(s: &'a str, mut f: impl FnMut(Cursor<'a>) -> Option<T>) -> Option<T> {
    positions(s).find_map(|i| f(Cursor { s, at: i }))
}

/// A regex `\bWORD` search: `f` tried after each `word` that starts on a word boundary.
pub(crate) fn after_word<'a, T>(
    s: &'a str,
    word: &str,
    mut f: impl FnMut(Cursor<'a>) -> Option<T>,
) -> Option<T> {
    positions(s).find_map(|i| {
        if !s[i..].starts_with(word) || !boundary(s, i) {
            return None;
        }
        f(Cursor {
            s,
            at: i + word.len(),
        })
    })
}

/// A `\bWORD\b` test.
pub(crate) fn has_word(s: &str, word: &str) -> bool {
    after_word(s, word, |c| c.at_boundary().then_some(())).is_some()
}

/// Splits at each `\r\n`, `\r` or `\n`, and at `\n\t` too when `jaero` is set.
pub(crate) fn split_lines(s: &str, jaero: bool) -> Vec<&str> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let (mut start, mut i) = (0, 0);
    while i < b.len() {
        let len = match (b[i], b.get(i + 1)) {
            (b'\r', Some(b'\n')) => 2,
            (b'\n', Some(b'\t')) if jaero => 2,
            (b'\r' | b'\n', _) => 1,
            _ => 0,
        };
        if len == 0 {
            i += 1;
        } else {
            out.push(&s[start..i]);
            i += len;
            start = i;
        }
    }
    out.push(&s[start..]);
    out
}

/// Each run of whitespace as one space.
pub(crate) fn collapse_spaces(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut space = false;
    for c in s.chars() {
        if c.is_whitespace() {
            if !space {
                out.push(' ');
            }
            space = true;
        } else {
            out.push(c);
            space = false;
        }
    }
    out
}

/// A position in a text, read forward. Each reader consumes what it matched and leaves the
/// cursor where it was when it fails, so a copy is a saved place to come back to.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Cursor<'a> {
    s: &'a str,
    at: usize,
}

impl<'a> Cursor<'a> {
    pub(crate) fn new(s: &'a str) -> Self {
        Self { s, at: 0 }
    }

    pub(crate) fn pos(&self) -> usize {
        self.at
    }

    pub(crate) fn rest(&self) -> &'a str {
        &self.s[self.at..]
    }

    pub(crate) fn at_end(&self) -> bool {
        self.at == self.s.len()
    }

    pub(crate) fn at_boundary(&self) -> bool {
        boundary(self.s, self.at)
    }

    pub(crate) fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    /// `l`, consumed.
    pub(crate) fn lit(&mut self, l: &str) -> Option<()> {
        self.rest().starts_with(l).then(|| self.at += l.len())
    }

    /// `l` when it is there: a greedy optional literal.
    pub(crate) fn eat(&mut self, l: &str) -> bool {
        self.lit(l).is_some()
    }

    /// The first of `options` that is there.
    pub(crate) fn one_of(&mut self, options: &[&'a str]) -> Option<&'a str> {
        let o = options.iter().find(|o| self.rest().starts_with(**o))?;
        self.at += o.len();
        Some(o)
    }

    /// At least `min` and at most `max` characters of a class, as many as there are.
    pub(crate) fn run(
        &mut self,
        min: usize,
        max: usize,
        class: fn(char) -> bool,
    ) -> Option<&'a str> {
        let rest = self.rest();
        let mut len = 0;
        let mut count = 0;
        for c in rest.chars() {
            if count == max || !class(c) {
                break;
            }
            len += c.len_utf8();
            count += 1;
        }
        (count >= min).then(|| {
            self.at += len;
            &rest[..len]
        })
    }

    /// Exactly `n` characters of a class.
    pub(crate) fn exactly(&mut self, n: usize, class: fn(char) -> bool) -> Option<&'a str> {
        self.run(n, n, class)
    }

    /// `hhmm` from 0000 to 2359.
    pub(crate) fn hhmm(&mut self) -> Option<&'a str> {
        let mut c = *self;
        let t = c.exactly(4, digit).filter(|t| is_hhmm(t))?;
        *self = c;
        Some(t)
    }

    /// One or more whitespace characters.
    pub(crate) fn spaces(&mut self) -> Option<()> {
        self.run(1, usize::MAX, char::is_whitespace).map(drop)
    }

    /// Any whitespace.
    pub(crate) fn skip_spaces(&mut self) {
        self.run(0, usize::MAX, char::is_whitespace);
    }

    /// The rest of the line, up to a `\n`; `None` unless that is the end of the text, a
    /// regex `(.*)$`.
    pub(crate) fn rest_of_text(&self) -> Option<&'a str> {
        let rest = self.rest();
        (!rest.contains('\n')).then_some(rest)
    }
}

mod unicode;

/// A regex `\d` character: any Unicode decimal digit, not only ASCII.
pub(crate) fn decimal(c: char) -> bool {
    c.is_ascii_digit() || (!c.is_ascii() && unicode::is_decimal(c))
}

/// `[\d-]`.
pub(crate) fn decimal_or_dash(c: char) -> bool {
    c == '-' || decimal(c)
}

/// A multi-line `^X` search: `f` tried at each line start, first line first.
pub(crate) fn search_lines<'a, T>(s: &'a str, f: impl FnMut(Cursor<'a>) -> Option<T>) -> Option<T> {
    Cursor::new(s).each_line_start(f)
}

/// The first result of `f` tried at each position from byte `from` on, leftmost first.
pub(crate) fn search_from<'a, T>(
    s: &'a str,
    from: usize,
    mut f: impl FnMut(Cursor<'a>) -> Option<T>,
) -> Option<T> {
    let rest = s.get(from..)?;
    rest.char_indices()
        .map(|(i, _)| from + i)
        .chain([s.len()])
        .find_map(|at| f(Cursor { s, at }))
}

/// A regex `replace_all`: each match `find` reports from a position on, left to right,
/// replaced by `with`.
pub(crate) fn replace_all<'a>(
    s: &'a str,
    mut find: impl FnMut(&'a str, usize) -> Option<(usize, usize)>,
    with: &str,
) -> std::borrow::Cow<'a, str> {
    let mut out = String::new();
    let (mut copied, mut from) = (0, 0);
    while from <= s.len() {
        let Some((start, end)) = find(s, from) else {
            break;
        };
        out.push_str(&s[copied..start]);
        out.push_str(with);
        copied = end;
        from = if end > start {
            end
        } else {
            end + s[end..].chars().next().map_or(1, char::len_utf8)
        };
    }
    if copied == 0 && out.is_empty() {
        return std::borrow::Cow::Borrowed(s);
    }
    out.push_str(&s[copied..]);
    std::borrow::Cow::Owned(out)
}

/// A greedy `class{min,max}` before `then`, as a free function.
pub(crate) fn greedy<'a, T>(
    c: Cursor<'a>,
    min: usize,
    max: usize,
    class: fn(char) -> bool,
    mut then: impl FnMut(Cursor<'a>) -> Option<T>,
) -> Option<T> {
    c.greedy(min, max, class, |_, k| then(k))
}

/// A lazy `class{min,max}?` before `then`, as a free function.
pub(crate) fn lazy<'a, T>(
    c: Cursor<'a>,
    min: usize,
    max: usize,
    class: fn(char) -> bool,
    mut then: impl FnMut(Cursor<'a>) -> Option<T>,
) -> Option<T> {
    c.lazy(min, max, class, |_, k| then(k))
}

/// A regex alternation of literals: each of `options` in order, followed by `then`.
pub(crate) fn alt<'a, T>(
    c: Cursor<'a>,
    options: &[&str],
    mut then: impl FnMut(Cursor<'a>) -> Option<T>,
) -> Option<T> {
    options.iter().find_map(|o| {
        let mut k = c;
        k.lit(o)?;
        then(k)
    })
}

/// A regex `(?:^|\s)`: the start of the text, or one whitespace character.
pub(crate) fn start_or_space<'a, T>(
    c: Cursor<'a>,
    mut then: impl FnMut(Cursor<'a>) -> Option<T>,
) -> Option<T> {
    if c.at == 0
        && let Some(t) = then(c)
    {
        return Some(t);
    }
    let mut k = c;
    k.exactly(1, char::is_whitespace)?;
    then(k)
}

/// A registration, `[A-Z0-9]{1,2}-?[A-Z0-9]{2,longest}`, then `then`.
pub(crate) fn registration<'a, T>(
    c: Cursor<'a>,
    longest: usize,
    mut then: impl FnMut(Cursor<'a>) -> Option<T>,
) -> Option<T> {
    greedy(c, 1, 2, alnum, |c| {
        let mut k = c;
        if k.lit("-").is_some()
            && let Some(t) = greedy(k, 2, longest, alnum, &mut then)
        {
            return Some(t);
        }
        greedy(c, 2, longest, alnum, &mut then)
    })
}

impl<'a> Cursor<'a> {
    /// The text from `start` up to here.
    pub(crate) fn since(&self, start: usize) -> &'a str {
        self.s.get(start..self.at).unwrap_or_default()
    }

    pub(crate) fn prev(&self) -> Option<char> {
        self.s[..self.at].chars().next_back()
    }

    /// `f` when it matches here, else nothing consumed: a greedy optional group.
    pub(crate) fn maybe<T>(&mut self, f: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        let mut c = *self;
        let t = f(&mut c)?;
        *self = c;
        Some(t)
    }

    /// Only whitespace left: a regex `\s*$`.
    pub(crate) fn only_spaces_left(&self) -> bool {
        self.rest().chars().all(char::is_whitespace)
    }

    /// `min` to `max` characters of a class and then `rest`, the longest run first: a greedy
    /// regex repeat, giving characters back until what follows it matches.
    pub(crate) fn greedy<T>(
        self,
        min: usize,
        max: usize,
        class: fn(char) -> bool,
        mut rest: impl FnMut(&'a str, Self) -> Option<T>,
    ) -> Option<T> {
        let mut c = self;
        let mut taken = c.run(min, max, class)?;
        let mut count = taken.chars().count();
        loop {
            let after = Self {
                s: self.s,
                at: self.at + taken.len(),
            };
            if let Some(t) = rest(taken, after) {
                return Some(t);
            }
            if count == min {
                return None;
            }
            let mut chars = taken.chars();
            chars.next_back();
            taken = chars.as_str();
            count -= 1;
        }
    }

    /// `min` to `max` characters of a class and then `rest`, the shortest run first: a lazy
    /// regex repeat.
    pub(crate) fn lazy<T>(
        self,
        min: usize,
        max: usize,
        class: fn(char) -> bool,
        mut rest: impl FnMut(&'a str, Self) -> Option<T>,
    ) -> Option<T> {
        let text = self.rest();
        let mut chars = text.char_indices();
        let (mut len, mut count) = (0, 0);
        loop {
            if count >= min {
                let after = Self {
                    s: self.s,
                    at: self.at + len,
                };
                if let Some(t) = rest(&text[..len], after) {
                    return Some(t);
                }
            }
            if count == max {
                return None;
            }
            let (i, c) = chars.next().filter(|(_, c)| class(*c))?;
            len = i + c.len_utf8();
            count += 1;
        }
    }

    pub(crate) fn at_line_start(&self) -> bool {
        self.at == 0 || self.s.as_bytes().get(self.at - 1) == Some(&b'\n')
    }

    /// A lazy multi-line `[\s\S]*?^X`: `f` tried here when a line starts here, then at each
    /// later line start.
    pub(crate) fn each_line_start<T>(self, mut f: impl FnMut(Self) -> Option<T>) -> Option<T> {
        let here = if self.at_line_start() { f(self) } else { None };
        here.or_else(|| {
            let rest = self.rest();
            rest.match_indices('\n').find_map(|(i, _)| {
                f(Self {
                    s: self.s,
                    at: self.at + i + 1,
                })
            })
        })
    }

    /// A greedy `.*X`: `f` tried at the rightmost place on this line where it matches.
    pub(crate) fn last_on_line<T>(self, mut f: impl FnMut(Self) -> Option<T>) -> Option<T> {
        let rest = self.rest();
        let line = rest.find('\n').map_or(rest, |end| &rest[..end]);
        let ends = line.char_indices().map(|(i, _)| i).chain([line.len()]);
        ends.rev().find_map(|i| {
            f(Self {
                s: self.s,
                at: self.at + i,
            })
        })
    }

    /// `0[1-9]|[12]X|3[01]`, a day of the month whose second digit after a 1 or 2 is of
    /// class `second` (`\d` or `[0-9]`).
    pub(crate) fn day(&mut self, second: fn(char) -> bool) -> Option<&'a str> {
        let mut c = *self;
        let tens = c.exactly(1, digit)?;
        let ok = match tens {
            "0" => c.exactly(1, |d| matches!(d, '1'..='9')),
            "1" | "2" => c.exactly(1, second),
            "3" => c.exactly(1, |d| matches!(d, '0' | '1')),
            _ => None,
        };
        ok?;
        let day = c.since(self.at);
        *self = c;
        Some(day)
    }

    /// `[01]X|2[0-3]`, an hour whose second digit after a 0 or 1 is of class `second`.
    pub(crate) fn hour(&mut self, second: fn(char) -> bool) -> Option<&'a str> {
        let mut c = *self;
        let tens = c.exactly(1, digit)?;
        let ok = match tens {
            "0" | "1" => c.exactly(1, second),
            "2" => c.exactly(1, |d| matches!(d, '0'..='3')),
            _ => None,
        };
        ok?;
        let hour = c.since(self.at);
        *self = c;
        Some(hour)
    }

    /// `hhmmss` from 000000 to 235959.
    pub(crate) fn hhmmss(&mut self) -> Option<&'a str> {
        let mut c = *self;
        c.hhmm()?;
        c.exactly(1, |d| matches!(d, '0'..='5'))?;
        c.exactly(1, digit)?;
        let time = c.since(self.at);
        *self = c;
        Some(time)
    }

    /// `\r?\n`.
    pub(crate) fn newline(&mut self) -> Option<()> {
        let mut c = *self;
        c.eat("\r");
        c.lit("\n")?;
        *self = c;
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_boundary_sits_between_word_and_non_word() {
        assert!(boundary("AB CD", 0));
        assert!(boundary("AB CD", 2));
        assert!(!boundary("AB CD", 1));
        assert!(boundary("AB", 2));
        assert!(!boundary("", 0));
    }

    #[test]
    fn lines_split_like_the_senders_break_them() {
        assert_eq!(split_lines("A\r\nB\rC\nD", false), ["A", "B", "C", "D"]);
        assert_eq!(split_lines("A\n\tB", true), ["A", "B"]);
        assert_eq!(split_lines("A\n\tB", false), ["A", "\tB"]);
        assert_eq!(split_lines("", false), [""]);
    }

    #[test]
    fn a_run_takes_what_its_class_and_limit_allow() {
        let mut c = Cursor::new("ABC12");
        assert_eq!(c.run(2, 2, upper), Some("AB"));
        assert_eq!(c.run(2, 5, upper), None);
        assert_eq!(c.pos(), 2);
        assert_eq!(c.run(1, 9, alnum), Some("C12"));
        assert!(c.at_end());
    }

    #[test]
    fn classes_follow_the_regex_unicode_tables() {
        assert!(decimal('7') && decimal('\u{663}') && decimal('\u{1D7D9}'));
        assert!(!decimal('\u{b2}') && !decimal('A'));
        assert!(is_word('\u{301}') && is_word('\u{e9}') && is_word('\u{203f}') && is_word('_'));
        assert!(!is_word('\u{b2}') && !is_word(' ') && !is_word('-'));
    }

    #[test]
    fn days_and_hours_keep_their_ranges() {
        let mut c = Cursor::new("31240");
        assert_eq!(c.day(digit), Some("31"));
        assert_eq!(c.hour(digit), None);
        assert_eq!(c.pos(), 2);
        assert_eq!(Cursor::new("1\u{663}").day(digit), None);
        assert_eq!(Cursor::new("1\u{663}").day(decimal), Some("1\u{663}"));
        assert_eq!(Cursor::new("00").day(digit), None);
        assert_eq!(Cursor::new("235959").hhmmss(), Some("235959"));
        assert_eq!(Cursor::new("235960").hhmmss(), None);
    }

    #[test]
    fn line_searches_pick_the_lazy_and_the_greedy_match() {
        fn at_x(mut c: Cursor<'_>) -> Option<&str> {
            c.lit("X")?;
            c.exactly(1, digit)
        }
        let s = "A X1\nX2\nX3 X4";
        assert_eq!(Cursor::new(s).each_line_start(at_x), Some("2"));
        assert_eq!(search_lines(s, at_x), Some("2"));
        let mut c = Cursor::new(s);
        assert!(c.eat("A"));
        assert_eq!(c.last_on_line(at_x), Some("1"));
        assert_eq!(Cursor::new("X3 X4").last_on_line(at_x), Some("4"));
    }
}
