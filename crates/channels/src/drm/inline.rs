//! Text held without heap.

use std::fmt;

/// UTF-8 text of at most `N` bytes, held inline: a receiver keeps what a station names without
/// allocating on the DSP thread. Longer text is cut at the last character that fits.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Inline<const N: usize> {
    bytes: [u8; N],
    used: usize,
}

impl<const N: usize> Default for Inline<N> {
    fn default() -> Self {
        Self {
            bytes: [0; N],
            used: 0,
        }
    }
}

impl<const N: usize> fmt::Debug for Inline<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_str().fmt(f)
    }
}

impl<const N: usize> Inline<N> {
    #[must_use]
    pub fn of(text: &str) -> Self {
        let mut inline = Self::default();
        inline.push_str(text);
        inline
    }

    /// `bytes` read as UTF-8, each invalid sequence replaced as `String::from_utf8_lossy` does.
    #[must_use]
    pub fn lossy(bytes: &[u8]) -> Self {
        let mut inline = Self::default();
        for chunk in bytes.utf8_chunks() {
            let fits = inline.push_str(chunk.valid())
                && (chunk.invalid().is_empty() || inline.push(char::REPLACEMENT_CHARACTER));
            if !fits {
                break;
            }
        }
        inline
    }

    /// Adds `c`, or says it no longer fits.
    pub fn push(&mut self, c: char) -> bool {
        let end = self.used + c.len_utf8();
        let Some(room) = self.bytes.get_mut(self.used..end) else {
            return false;
        };
        c.encode_utf8(room);
        self.used = end;
        true
    }

    /// Adds `text` up to the first character that no longer fits, and says whether all did.
    pub fn push_str(&mut self, text: &str) -> bool {
        text.chars().all(|c| self.push(c))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.used]).unwrap_or_default()
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.used == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_bytes_are_replaced_as_the_standard_library_does() {
        for bytes in [
            &b"Rust Wave"[..],
            b"caf\xC3\xA9",
            b"a\xFFb\xC3",
            b"\xE2\x82",
            b"\xF0\x9F\x98\x80 \x80\x80",
        ] {
            assert_eq!(
                Inline::<64>::lossy(bytes).as_str(),
                String::from_utf8_lossy(bytes)
            );
        }
    }

    #[test]
    fn text_past_the_room_is_cut_at_a_character() {
        let cut = Inline::<4>::of("cafés");
        assert_eq!(cut.as_str(), "caf");
        assert_eq!(cut, Inline::of("caf"));
        assert_eq!(Inline::<4>::lossy(b"ab\xFFcd").as_str(), "ab");
        assert!(Inline::<4>::default().is_empty());
        assert_eq!(format!("{:?}", Inline::<8>::of("eng")), "\"eng\"");
    }
}
