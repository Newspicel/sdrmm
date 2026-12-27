/// Digits a frequency readout shows: up to 999.999999999 GHz.
pub const DIGITS: usize = 12;

/// The digits of `hz`, most significant first, zero padded to [`DIGITS`].
#[must_use]
pub fn digits(hz: f64) -> [u8; DIGITS] {
    let mut left = hz.max(0.0).round() as u64;
    let mut out = [0; DIGITS];
    for slot in out.iter_mut().rev() {
        *slot = (left % 10) as u8;
        left /= 10;
    }
    out
}

/// `hz` grouped in threes with dots, as "100.000.000".
#[must_use]
pub fn grouped(hz: f64) -> String {
    let text = (hz.max(0.0).round() as u64).to_string();
    let mut out = String::with_capacity(text.len() + text.len() / 3);
    for (index, ch) in text.chars().enumerate() {
        if index > 0 && (text.len() - index).is_multiple_of(3) {
            out.push('.');
        }
        out.push(ch);
    }
    out
}

/// The place value of digit `index` of [`digits`].
#[must_use]
pub fn place(index: usize) -> f64 {
    10f64.powi(i32::try_from(DIGITS.saturating_sub(index + 1)).unwrap_or(0))
}

/// A round frequency in its own unit, as "1 kHz" or "100 Hz".
#[must_use]
pub fn readable(hz: f64) -> String {
    let (value, unit) = match hz.abs() {
        at if at >= 1e9 => (hz / 1e9, "GHz"),
        at if at >= 1e6 => (hz / 1e6, "MHz"),
        at if at >= 1e3 => (hz / 1e3, "kHz"),
        _ => (hz, "Hz"),
    };
    let text = format!("{value:.3}");
    format!(
        "{} {unit}",
        text.trim_end_matches('0').trim_end_matches('.')
    )
}

/// `hz` moved by `steps` of digit `index`, never below zero.
#[must_use]
pub fn step(hz: f64, index: usize, steps: i32) -> f64 {
    place(index).mul_add(f64::from(steps), hz).max(0.0)
}

/// A typed frequency: plain Hz, or with a k, M or G suffix.
#[must_use]
pub fn parse(text: &str) -> Option<f64> {
    let text = text.trim().replace(',', ".");
    let (number, scale) = match text.chars().last()? {
        'k' | 'K' => (&text[..text.len() - 1], 1e3),
        'm' | 'M' => (&text[..text.len() - 1], 1e6),
        'g' | 'G' => (&text[..text.len() - 1], 1e9),
        _ => (text.as_str(), 1.0),
    };
    let hz = number.trim().parse::<f64>().ok()? * scale;
    (hz.is_finite() && hz >= 0.0).then_some(hz)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_read_in_their_unit() {
        assert_eq!(readable(1_000.0), "1 kHz");
        assert_eq!(readable(100.0), "100 Hz");
        assert_eq!(readable(12_500_000.0), "12.5 MHz");
    }

    #[test]
    fn digits_pad_to_twelve() {
        assert_eq!(digits(100_000_000.0), [0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn groups_in_threes() {
        assert_eq!(grouped(145_500_000.0), "145.500.000");
        assert_eq!(grouped(7_074.0), "7.074");
        assert_eq!(grouped(999.0), "999");
    }

    #[test]
    fn steps_the_named_digit() {
        assert_eq!(step(100_000_000.0, 3, 1), 200_000_000.0);
        assert_eq!(step(100_000_000.0, DIGITS - 1, -3), 99_999_997.0);
        assert_eq!(step(5.0, 10, -1), 0.0);
    }

    #[test]
    fn parses_suffixes() {
        assert_eq!(parse("100.1M"), Some(100_100_000.0));
        assert_eq!(parse("7074k"), Some(7_074_000.0));
        assert_eq!(parse("145500000"), Some(145_500_000.0));
        assert_eq!(parse("1,2G"), Some(1_200_000_000.0));
        assert_eq!(parse("-3"), None);
        assert_eq!(parse("abc"), None);
    }
}
