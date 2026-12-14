//! FITS images, the file format astronomy software reads (FITS Standard 4.0).

const CARD: usize = 80;
const BLOCK: usize = 2_880;
const KEY: usize = 8;
const FIXED_VALUE_END: usize = 30;
const MIN_TEXT: usize = 8;
const MAX_TEXT: usize = CARD - KEY - 4;
const BITPIX_F32: i64 = -32;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FitsError {
    #[error("{pixels} pixels do not fill axes of {expected}")]
    Shape { pixels: usize, expected: usize },
    #[error("an image needs at least one axis with pixels on it")]
    Empty,
}

/// One image of 32 bit floats with its header. A pixel that is not a number reads as blank.
#[derive(Clone, Debug, PartialEq)]
pub struct FitsImage {
    cards: Vec<String>,
    pixels: Vec<f32>,
}

impl FitsImage {
    /// `pixels` run along the first axis fastest, as FITS stores them.
    pub fn new(axes: &[usize], pixels: Vec<f32>) -> Result<Self, FitsError> {
        let expected: usize = axes.iter().product();
        if axes.is_empty() || expected == 0 {
            return Err(FitsError::Empty);
        }
        if pixels.len() != expected {
            return Err(FitsError::Shape {
                pixels: pixels.len(),
                expected,
            });
        }
        let mut cards = vec![
            fixed("SIMPLE", "T", "FITS standard"),
            fixed("BITPIX", &BITPIX_F32.to_string(), "32 bit floats"),
            fixed("NAXIS", &axes.len().to_string(), ""),
        ];
        for (index, length) in axes.iter().enumerate() {
            cards.push(fixed(
                &format!("NAXIS{}", index + 1),
                &length.to_string(),
                "",
            ));
        }
        Ok(Self { cards, pixels })
    }

    #[must_use]
    pub fn text(mut self, key: &str, value: &str, comment: &str) -> Self {
        let kept: String = value
            .chars()
            .filter(|letter| letter.is_ascii() && !letter.is_ascii_control())
            .take(MAX_TEXT)
            .collect();
        let quoted = format!("'{:<MIN_TEXT$}'", kept.replace('\'', "''"));
        self.cards.push(card(key, &quoted, comment));
        self
    }

    /// A number that is not finite has no FITS spelling, so its card is left out.
    #[must_use]
    pub fn number(mut self, key: &str, value: f64, comment: &str) -> Self {
        if value.is_finite() {
            self.cards
                .push(fixed(key, &format!("{value:.12E}"), comment));
        }
        self
    }

    #[must_use]
    pub fn integer(mut self, key: &str, value: i64, comment: &str) -> Self {
        self.cards.push(fixed(key, &value.to_string(), comment));
        self
    }

    #[must_use]
    pub fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(BLOCK * 2 + self.pixels.len() * size_of::<f32>());
        for line in self.cards.iter().map(String::as_str).chain(["END"]) {
            out.extend_from_slice(format!("{line:<CARD$}").as_bytes());
        }
        pad(&mut out, b' ');
        for pixel in &self.pixels {
            out.extend_from_slice(&pixel.to_be_bytes());
        }
        pad(&mut out, 0);
        out
    }
}

fn pad(out: &mut Vec<u8>, with: u8) {
    out.resize(out.len().div_ceil(BLOCK) * BLOCK, with);
}

fn keyword(key: &str) -> String {
    key.chars()
        .map(|letter| letter.to_ascii_uppercase())
        .filter(|letter| letter.is_ascii_alphanumeric() || matches!(letter, '-' | '_'))
        .take(KEY)
        .collect()
}

fn fixed(key: &str, value: &str, comment: &str) -> String {
    let width = FIXED_VALUE_END - KEY - 2;
    card(key, &format!("{value:>width$}"), comment)
}

fn card(key: &str, value: &str, comment: &str) -> String {
    let mut line = format!("{:<KEY$}= {value}", keyword(key));
    if !comment.is_empty() {
        line.push_str(" / ");
        line.extend(
            comment
                .chars()
                .filter(|letter| letter.is_ascii() && !letter.is_ascii_control()),
        );
    }
    line.truncate(CARD);
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cards(bytes: &[u8]) -> Vec<String> {
        bytes
            .chunks(CARD)
            .map(|card| String::from_utf8_lossy(card).into_owned())
            .take_while(|card| !card.starts_with("END"))
            .collect()
    }

    fn image() -> FitsImage {
        match FitsImage::new(&[3, 2], vec![1.0, 2.0, 3.0, 4.0, f32::NAN, -6.5]) {
            Ok(image) => image,
            Err(error) => panic!("{error}"),
        }
    }

    #[test]
    fn the_file_is_whole_blocks_with_the_mandatory_header_first() {
        let bytes = image().bytes();
        assert_eq!(bytes.len(), 2 * BLOCK);
        let header = cards(&bytes);
        assert_eq!(
            header[0],
            format!("{:<80}", "SIMPLE  =                    T / FITS standard")
        );
        assert_eq!(
            header[1],
            format!("{:<80}", "BITPIX  =                  -32 / 32 bit floats")
        );
        assert_eq!(
            header[2],
            format!("{:<80}", "NAXIS   =                    2")
        );
        assert_eq!(
            header[3],
            format!("{:<80}", "NAXIS1  =                    3")
        );
        assert_eq!(
            header[4],
            format!("{:<80}", "NAXIS2  =                    2")
        );
        assert!(bytes[CARD * 5..CARD * 5 + 3] == *b"END");
        assert!(bytes[CARD * 6..BLOCK].iter().all(|byte| *byte == b' '));
    }

    #[test]
    fn pixels_are_big_endian_and_padded_with_zeros() {
        let bytes = image().bytes();
        assert_eq!(bytes[BLOCK..BLOCK + 4], 1.0_f32.to_be_bytes());
        assert_eq!(bytes[BLOCK + 20..BLOCK + 24], (-6.5_f32).to_be_bytes());
        let blank = f32::from_be_bytes([
            bytes[BLOCK + 16],
            bytes[BLOCK + 17],
            bytes[BLOCK + 18],
            bytes[BLOCK + 19],
        ]);
        assert!(blank.is_nan());
        assert!(bytes[BLOCK + 24..].iter().all(|byte| *byte == 0));
    }

    #[test]
    fn numbers_end_in_column_thirty_and_carry_a_decimal_point() {
        let bytes = image().number("RESTFRQ", 1_420_405_751.768, "Hz").bytes();
        let line = &cards(&bytes)[5];
        assert_eq!(&line[..30], "RESTFRQ =     1.420405751768E9");
        assert!(line[30..].starts_with(" / Hz"));
    }

    #[test]
    fn text_is_quoted_padded_and_its_quotes_doubled() {
        let bytes = image()
            .text("OBJECT", "Cas A", "")
            .text("observer", "O'Neil\n", "who")
            .bytes();
        let header = cards(&bytes);
        assert!(
            header[5].starts_with("OBJECT  = 'Cas A   '"),
            "{}",
            header[5]
        );
        assert!(
            header[6].starts_with("OBSERVER= 'O''Neil ' / who"),
            "{}",
            header[6]
        );
    }

    #[test]
    fn a_number_that_is_not_finite_writes_no_card() {
        let bytes = image()
            .number("TSYS", f64::NAN, "K")
            .integer("NREAD", 7, "")
            .bytes();
        let header = cards(&bytes);
        assert_eq!(header.len(), 6);
        assert!(header[5].starts_with("NREAD   =                    7"));
    }

    #[test]
    fn every_card_is_eighty_ascii_columns() {
        let long = "x".repeat(200);
        let bytes = image().text("COMMENTX", &long, &long).bytes();
        assert_eq!(bytes.len() % BLOCK, 0);
        assert!(bytes[..BLOCK].is_ascii());
        assert_eq!(cards(&bytes)[5].len(), CARD);
    }

    #[test]
    fn pixels_must_fill_the_axes() {
        assert_eq!(
            FitsImage::new(&[2, 2], vec![0.0; 3]),
            Err(FitsError::Shape {
                pixels: 3,
                expected: 4
            })
        );
        assert_eq!(FitsImage::new(&[], Vec::new()), Err(FitsError::Empty));
        assert_eq!(FitsImage::new(&[0, 4], Vec::new()), Err(FitsError::Empty));
    }
}
