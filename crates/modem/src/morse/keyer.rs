use super::pattern;

/// One dot lasts this many seconds over the speed in words a minute: the word PARIS, gap
/// included, is fifty dots long.
pub const PARIS_DOT_S: f64 = 1.2;

/// The gaps between characters and between words, in dots.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spacing {
    pub letter: f64,
    pub word: f64,
}

impl Spacing {
    pub const STANDARD: Self = Self {
        letter: 3.0,
        word: 7.0,
    };

    /// Characters keyed at `wpm` with their gaps stretched so the text runs at
    /// `effective_wpm`, after ARRL's "A Standard for Morse Timing Using the Farnsworth
    /// Technique". An effective speed at or above `wpm` keeps standard spacing.
    #[must_use]
    pub fn farnsworth(wpm: f32, effective_wpm: f32) -> Self {
        let (char_wpm, overall_wpm) = (f64::from(wpm), f64::from(effective_wpm));
        if !(overall_wpm > 0.0 && overall_wpm < char_wpm) {
            return Self::STANDARD;
        }
        let delay_s = (60.0 * char_wpm - 37.2 * overall_wpm) / (overall_wpm * char_wpm);
        let dot_s = PARIS_DOT_S / char_wpm;
        Self {
            letter: 3.0 * delay_s / 19.0 / dot_s,
            word: 7.0 * delay_s / 19.0 / dot_s,
        }
    }
}

/// One stretch with the key down or up, in dots.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Run {
    pub on: bool,
    pub dots: f64,
}

enum Token {
    Space,
    /// The patterns keyed as one character: one for a letter, several for a prosign.
    Sign(Vec<&'static str>),
    Unknown(char),
}

/// A prosign written as `<AR>`: its letters keyed with no gap between them.
fn prosign(inner: &str) -> Option<Vec<&'static str>> {
    if inner.is_empty() {
        return None;
    }
    inner.chars().map(pattern).collect()
}

fn tokens(text: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut rest = text;
    while let Some(ch) = rest.chars().next() {
        rest = &rest[ch.len_utf8()..];
        let token = match ch {
            ' ' => Token::Space,
            '<' => {
                let found = rest
                    .split_once('>')
                    .and_then(|(inner, after)| Some((prosign(inner)?, after)));
                match found {
                    Some((patterns, after)) => {
                        rest = after;
                        Token::Sign(patterns)
                    }
                    None => Token::Unknown(ch),
                }
            }
            _ => pattern(ch).map_or(Token::Unknown(ch), |found| Token::Sign(vec![found])),
        };
        tokens.push(token);
    }
    tokens
}

/// The first character of `text` Morse has no sign for, a broken `<` prosign included.
#[must_use]
pub fn unsendable(text: &str) -> Option<char> {
    tokens(text).into_iter().find_map(|token| match token {
        Token::Unknown(ch) => Some(ch),
        _ => None,
    })
}

/// The runs that key `text`: a dot, a dash of three, one dot between elements and the
/// `spacing` gaps between characters and words. Prosigns such as `<AR>` or `<SK>` go as one
/// character. Characters with no sign are skipped; [`unsendable`] finds them first.
#[must_use]
pub fn runs(text: &str, spacing: Spacing) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    let mut gap = spacing.letter;
    for token in tokens(text) {
        match token {
            Token::Space => gap = spacing.word,
            Token::Unknown(_) => {}
            Token::Sign(patterns) => {
                if !runs.is_empty() {
                    runs.push(Run {
                        on: false,
                        dots: gap,
                    });
                }
                gap = spacing.letter;
                push_elements(&mut runs, &patterns);
            }
        }
    }
    runs
}

fn push_elements(runs: &mut Vec<Run>, patterns: &[&str]) {
    for (at, element) in patterns.iter().flat_map(|found| found.chars()).enumerate() {
        if at > 0 {
            runs.push(Run {
                on: false,
                dots: 1.0,
            });
        }
        let dots = if element == '-' { 3.0 } else { 1.0 };
        runs.push(Run { on: true, dots });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keyed(text: &str, spacing: Spacing) -> String {
        runs(text, spacing)
            .iter()
            .map(|run| {
                let mark = if run.on { "=" } else { "." };
                mark.repeat(run.dots.round() as usize)
            })
            .collect()
    }

    #[test]
    fn elements_letters_and_words_take_paris_timing() {
        assert_eq!(keyed("ET", Spacing::STANDARD), "=...===");
        assert_eq!(keyed(" e  t ", Spacing::STANDARD), "=.......===");
        let paris: f64 = runs("PARIS", Spacing::STANDARD)
            .iter()
            .map(|r| r.dots)
            .sum();
        assert_eq!(paris + Spacing::STANDARD.word, 50.0);
    }

    #[test]
    fn a_prosign_is_one_character_with_no_letter_gap() {
        assert_eq!(
            keyed("<AR>", Spacing::STANDARD),
            keyed("+", Spacing::STANDARD)
        );
        assert_eq!(keyed("<sk>", Spacing::STANDARD), "=.=.=.===.=.===");
        assert_eq!(
            keyed("K <BT> K", Spacing::STANDARD),
            keyed("K = K", Spacing::STANDARD)
        );
    }

    #[test]
    fn unsendable_finds_what_runs_skip() {
        assert_eq!(unsendable("CQ DE DL1ABC <AR> <SK> 73?"), None);
        assert_eq!(unsendable("50%"), Some('%'));
        assert_eq!(unsendable("<AR"), Some('<'));
        assert_eq!(unsendable("<>"), Some('<'));
        assert_eq!(unsendable("<A#>"), Some('<'));
        assert_eq!(
            keyed("E#E", Spacing::STANDARD),
            keyed("EE", Spacing::STANDARD)
        );
    }

    #[test]
    fn farnsworth_stretches_only_the_gaps_to_the_effective_speed() {
        assert_eq!(Spacing::farnsworth(20.0, 20.0), Spacing::STANDARD);
        assert_eq!(Spacing::farnsworth(20.0, 25.0), Spacing::STANDARD);
        let spacing = Spacing::farnsworth(20.0, 10.0);
        assert!((spacing.word / spacing.letter - 7.0 / 3.0).abs() < 1e-9);
        let marks: f64 = runs("PARIS", Spacing::STANDARD)
            .iter()
            .map(|r| r.dots)
            .sum::<f64>()
            - 4.0 * Spacing::STANDARD.letter;
        let paris_s = (marks + 4.0 * spacing.letter + spacing.word) * PARIS_DOT_S / 20.0;
        assert!(
            (paris_s - 60.0 / 10.0).abs() < 1e-9,
            "PARIS lasts {paris_s} s"
        );
    }
}
