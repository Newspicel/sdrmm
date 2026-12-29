//! The letters a radio can store, and the room each one takes.

use encoding_rs::GBK;

use crate::bits::get_u8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Letters {
    #[default]
    Utf16,
    /// One byte for ASCII and two for the rest, as radios built for China keep their text.
    Gbk,
}

const FIRST_ACCENTED: u32 = 0xc0;
/// What stands in for the accented Latin letters GBK leaves out.
const PLAIN: &[u8; 64] = b"AAAAAAACEEEEIIIIDNOOOOOxOUUUUYTsaaaaaaaceeeeiiiidnooooo/ouuuuyty";

fn gbk_width(c: char) -> Option<usize> {
    if c.is_control() || c == '\u{20ac}' {
        return None;
    }
    let mut buffer = [0u8; 4];
    let (bytes, _, lost) = GBK.encode(c.encode_utf8(&mut buffer));
    (!lost).then_some(bytes.len())
}

fn plain(c: char) -> char {
    u32::from(c)
        .checked_sub(FIRST_ACCENTED)
        .and_then(|at| PLAIN.get(at as usize))
        .map_or('?', |plain| char::from(*plain))
}

impl Letters {
    /// The room a letter takes, or nothing when the radio cannot store it.
    fn width(self, c: char) -> Option<usize> {
        match self {
            Self::Utf16 => Some(c.len_utf16()),
            Self::Gbk => gbk_width(c),
        }
    }

    /// Cuts to the room a radio has, counted the way it counts.
    #[must_use]
    pub fn shorten(self, name: &str, max: usize) -> &str {
        let mut used = 0;
        name.char_indices()
            .find_map(|(at, c)| {
                used += self.width(c).unwrap_or(1);
                (used > max).then_some(at)
            })
            .and_then(|end| name.get(..end))
            .map_or(name, str::trim_end)
    }

    /// The name in letters the radio has, or nothing when none of its own are left.
    #[must_use]
    pub fn spell(self, name: &str, max: usize) -> String {
        let mut own = false;
        let spelled: String = name
            .chars()
            .map(|c| {
                let known = if self.width(c).is_some() { c } else { plain(c) };
                own |= known != '?' && !known.is_whitespace() || c == '?';
                known
            })
            .collect();
        if own {
            self.shorten(&spelled, max).to_owned()
        } else {
            String::new()
        }
    }
}

/// Reads up to a zero or `end`, and drops control bytes and halves of letters.
#[must_use]
pub fn read_gbk(data: &[u8], offset: usize, max_len: usize, end: u8) -> String {
    let held: Vec<u8> = (offset..offset + max_len)
        .map(|at| get_u8(data, at))
        .take_while(|byte| *byte != 0 && *byte != end)
        .collect();
    let (text, _) = GBK.decode_without_bom_handling(&held);
    let kept: String = text
        .chars()
        .filter(|c| !c.is_control() && *c != char::REPLACEMENT_CHARACTER)
        .collect();
    kept.trim().to_owned()
}

/// Fills `data` with the text and then `end`, or leaves it alone when the text does not fit.
pub fn write_gbk(data: &mut [u8], text: &str, end: u8) -> Option<()> {
    text.chars().all(|c| gbk_width(c).is_some()).then_some(())?;
    let (bytes, _, _) = GBK.encode(text);
    let room = data.get_mut(..bytes.len())?;
    room.copy_from_slice(&bytes);
    data.get_mut(bytes.len()..)?.fill(end);
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn length_counts_the_units_a_radio_stores() {
        assert_eq!(Letters::Utf16.shorten("Grüße", 5), "Grüße");
        assert_eq!(Letters::Utf16.shorten("AB\u{1f4fb}", 3), "AB");
        assert_eq!(Letters::Utf16.shorten("AB\u{1f4fb}", 4), "AB\u{1f4fb}");
        assert_eq!(Letters::Gbk.shorten("Grün", 4), "Grü");
        assert_eq!(Letters::Gbk.shorten("Grün", 3), "Gr");
    }

    #[test]
    fn letters_a_radio_lacks_become_plain_ones() {
        assert_eq!(Letters::Gbk.spell("Grüße Öl", 16), "Grüse Ol");
        assert_eq!(Letters::Gbk.spell("DB0ŁA", 16), "DB0?A");
        assert_eq!(Letters::Gbk.spell("Канал", 16), "Канал");
        assert_eq!(Letters::Gbk.spell("\u{1f4fb}", 16), "");
        assert_eq!(Letters::Gbk.spell("?", 16), "?");
        assert_eq!(Letters::Utf16.spell("Łódź", 16), "Łódź");
    }

    #[test]
    fn text_is_stored_the_way_the_factory_software_does() {
        let mut data = [0u8; 8];
        write_gbk(&mut data, "Tür", 0xff).expect("room");
        assert_eq!(data, [b'T', 0xa8, 0xb9, b'r', 0xff, 0xff, 0xff, 0xff]);
        assert_eq!(read_gbk(&data, 0, 8, 0xff), "Tür");
        assert_eq!(write_gbk(&mut data, "123456789", 0xff), None);
        assert_eq!(write_gbk(&mut data, "\u{1f4fb}", 0xff), None);
        assert_eq!(read_gbk(&data, 0, 8, 0xff), "Tür");
    }

    #[test]
    fn what_is_no_letter_is_left_out() {
        assert_eq!(read_gbk(&[0x05, b'A', 0xfc, 0xff], 0, 4, 0xff), "A");
        assert_eq!(read_gbk(&[b'A', 0, b'B'], 0, 3, 0xff), "A");
    }
}
