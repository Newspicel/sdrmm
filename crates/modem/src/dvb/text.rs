//! Text of an EN 300 468 descriptor (annex A): an optional selector picks the character table.

mod tables;

use tables::{ACCENTS, Accent, ISO_6937, iso8859};

/// The first code of a single-byte table's upper half.
const UPPER_HALF: u8 = 0xA0;
/// UTF-8 bytes one byte of descriptor text decodes to at most.
pub(crate) const MAX_EXPANSION: usize = 3;

/// Appends `bytes` to `out` without its control codes. A character no table here gives reads as
/// a replacement character.
pub(crate) fn decode(bytes: &[u8], out: &mut String) {
    match bytes {
        [0x10, 0x00, part, text @ ..] => decode_iso8859(*part, text, out),
        [0x11, text @ ..] => decode_ucs2(text, out),
        [0x15, text @ ..] => decode_utf8(text, out),
        [0x12..=0x14, text @ ..] | [0x1F, _, text @ ..] => {
            extend(out, text.iter().map(|&byte| upper(None, byte)));
        }
        [selector @ 0x01..=0x0B, text @ ..] => decode_iso8859(selector + 4, text, out),
        text => decode_iso6937(text, out),
    }
}

fn decode_iso8859(part: u8, text: &[u8], out: &mut String) {
    if part == 1 {
        extend(out, text.iter().map(|&byte| char::from(byte)));
    } else {
        let table = iso8859(part);
        extend(out, text.iter().map(|&byte| upper(table, byte)));
    }
}

fn decode_ucs2(text: &[u8], out: &mut String) {
    let units = text
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&pair| u16::from_be_bytes(pair));
    extend(
        out,
        char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)),
    );
}

fn decode_utf8(text: &[u8], out: &mut String) {
    for chunk in text.utf8_chunks() {
        extend(out, chunk.valid().chars());
        if !chunk.invalid().is_empty() {
            out.push(char::REPLACEMENT_CHARACTER);
        }
    }
}

fn decode_iso6937(text: &[u8], out: &mut String) {
    let mut accent = None;
    for &byte in text {
        if let Some(found) = ACCENTS.iter().find(|accent| accent.code == byte) {
            accent = Some(found);
            continue;
        }
        let letter = upper(Some(ISO_6937), byte);
        match accent.take() {
            Some(accent) => accented(accent, letter, out),
            None => push(out, letter),
        }
    }
}

fn accented(accent: &Accent, letter: char, out: &mut String) {
    let composed = accent
        .letters
        .chars()
        .zip(accent.composed.chars())
        .find_map(|(plain, composed)| (plain == letter).then_some(composed));
    if let Some(composed) = composed {
        out.push(composed);
    } else {
        push(out, letter);
        out.push(accent.mark);
    }
}

/// The character of `byte` in a table whose lower half is ASCII.
fn upper(table: Option<&str>, byte: u8) -> char {
    match byte.checked_sub(UPPER_HALF) {
        None => char::from(byte),
        Some(index) => table
            .and_then(|table| table.chars().nth(usize::from(index)))
            .unwrap_or(char::REPLACEMENT_CHARACTER),
    }
}

fn extend(out: &mut String, text: impl Iterator<Item = char>) {
    for c in text {
        push(out, c);
    }
}

/// Appends `c` unless it is a control code, which multi-byte tables carry in a private range. A
/// line break becomes a space, so the words it parts stay apart.
fn push(out: &mut String, c: char) {
    match c {
        '\u{8A}' | '\u{E08A}' => out.push(' '),
        '\u{E080}'..='\u{E09F}' => {}
        c if c.is_control() => {}
        c => out.push(c),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(bytes: &[u8]) -> String {
        let mut out = String::new();
        decode(bytes, &mut out);
        out
    }

    #[test]
    fn every_table_reads_its_own_letters() {
        let names: [(&[u8], &str); 17] = [
            (b"K\xC8oln \xA4 \xC2e\xE1", "Köln € éÆ"),
            (b"\x01\xBF\xE0\xE0", "Прр"),
            (b"\x02\xC7\xE4", "\u{627}\u{644}"),
            (b"\x03\xC5\xF1\xF4", "Ερτ"),
            (b"\x04\xF9\xEC", "\u{5E9}\u{5DC}"),
            (b"\x05\xDDz\xFEm", "İzşm"),
            (b"\x06\xA7\xBA", "§š"),
            (b"\x07\xA1\xB7", "กท"),
            (b"\x09\xD0\xFE", "Šž"),
            (b"\x0A\xD0\xDE", "ŴŶ"),
            (b"\x0B\xA4\xBC", "€Œ"),
            (b"\x10\x00\x01\xD6\xDF", "Öß"),
            (b"\x10\x00\x02\xA3\xF3d\xBC", "Łódź"),
            (b"\x10\x00\x03\xA1\xE6", "Ħĉ"),
            (b"\x10\x00\x04\xAA\xDE", "ĒŪ"),
            (b"\x11\x04\x1F\x00A", "ПA"),
            (b"\x15\xD0\x9F\xC3\xB6", "Пö"),
        ];
        for (bytes, text) in names {
            assert_eq!(read(bytes), text, "{bytes:02X?}");
        }
    }

    #[test]
    fn every_single_byte_table_fills_its_upper_half() {
        for table in (2..=15).filter_map(iso8859).chain([ISO_6937]) {
            assert_eq!(table.chars().count(), 96, "{table}");
        }
        for accent in &ACCENTS {
            assert_eq!(
                accent.letters.chars().count(),
                accent.composed.chars().count(),
                "{:02X}",
                accent.code
            );
        }
    }

    #[test]
    fn control_codes_go_and_a_line_break_parts_words() {
        assert_eq!(read(b"\x86One\x87\x8ATwo\n"), "One Two");
        assert_eq!(read(b"\x15\xEE\x82\x86One\xEE\x82\x8ATwo"), "One Two");
    }

    #[test]
    fn an_accent_no_letter_composes_with_keeps_its_mark() {
        assert_eq!(read(b"\xC8q"), "q\u{308}");
        assert_eq!(read(b"One\xC8"), "One");
    }

    #[test]
    fn unreadable_text_shows_as_replacement_characters() {
        assert_eq!(read(b"\x13A\xB0"), "A\u{FFFD}");
        assert_eq!(read(b"\x08\xC1"), "\u{FFFD}");
        assert_eq!(read(b"\x15A\xFF"), "A\u{FFFD}");
    }

    #[test]
    fn no_byte_decodes_to_more_than_the_room_set_aside() {
        for selector in 0x00..=0x1F {
            for byte in 0x20..=0xFF {
                let bytes = [selector, byte, byte, byte, byte, byte, byte];
                assert!(read(&bytes).len() <= MAX_EXPANSION * bytes.len());
            }
        }
    }
}
