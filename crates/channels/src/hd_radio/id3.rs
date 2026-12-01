//! The ID3v2.3 tags program service data carries: what is playing.

const HEADER: usize = 10;
const SEPARATOR: &str = " - ";
/// UTF-8 bytes a tag of `bytes` can name at most: each Latin-1 byte may take two.
pub const fn text_room(bytes: usize) -> usize {
    2 * bytes + SEPARATOR.len()
}

/// The title and artist frames a PSD tag carries, undecoded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Tags<'a> {
    title: Option<&'a [u8]>,
    artist: Option<&'a [u8]>,
}

/// Writes "Artist - Title", or whichever of the two the tag names, into `now`. False when
/// `bytes` is no tag or names neither.
pub fn now_playing(bytes: &[u8], now: &mut String) -> bool {
    now.clear();
    let Some(tags) = parse(bytes) else {
        return false;
    };
    let artist = tags.artist.is_some_and(|body| append_text(body, now));
    if artist {
        now.push_str(SEPARATOR);
    }
    let title = tags.title.is_some_and(|body| append_text(body, now));
    if artist && !title {
        now.truncate(now.len() - SEPARATOR.len());
    }
    artist || title
}

fn parse(bytes: &[u8]) -> Option<Tags<'_>> {
    if bytes.len() < HEADER || &bytes[..5] != b"ID3\x03\x00" || bytes[5] != 0 {
        return None;
    }
    let size = bytes[6..10]
        .iter()
        .fold(0usize, |acc, &b| acc << 7 | usize::from(b & 0x7f))
        + HEADER;
    let end = size.min(bytes.len());
    let mut tags = Tags::default();
    let mut at = HEADER;
    while at + HEADER <= end {
        let id = &bytes[at..at + 4];
        let len = bytes[at + 4..at + 8]
            .iter()
            .fold(0usize, |acc, &b| acc << 8 | usize::from(b));
        let body_start = at + HEADER;
        if body_start + len > end {
            break;
        }
        let body = &bytes[body_start..body_start + len];
        match id {
            b"TIT2" => tags.title = Some(body),
            b"TPE1" => tags.artist = Some(body),
            _ => {}
        }
        at = body_start + len;
    }
    Some(tags)
}

/// Appends a text frame's body to `out`, trimmed; whether any text was left.
fn append_text(body: &[u8], out: &mut String) -> bool {
    let start = out.len();
    let Some((&encoding, rest)) = body.split_first() else {
        return false;
    };
    if encoding == 1 {
        out.extend(ucs2(rest));
    } else {
        out.extend(rest.iter().map(|&b| char::from(b)));
    }
    let kept = out[start..].trim_end_matches('\0').trim_end().len();
    out.truncate(start + kept);
    let lead = kept - out[start..].trim_start().len();
    out.drain(start..start + lead);
    out.len() > start
}

/// UCS-2 text, big endian when its byte order mark says so and little endian otherwise.
pub fn ucs2(bytes: &[u8]) -> impl Iterator<Item = char> + '_ {
    let (big_endian, body) = match bytes {
        [0xfe, 0xff, rest @ ..] => (true, rest),
        [0xff, 0xfe, rest @ ..] => (false, rest),
        _ => (false, bytes),
    };
    let units = body.as_chunks::<2>().0.iter().map(move |&pair| {
        if big_endian {
            u16::from_be_bytes(pair)
        } else {
            u16::from_le_bytes(pair)
        }
    });
    char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(id: [u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = id.to_vec();
        out.extend((body.len() as u32).to_be_bytes());
        out.extend([0, 0]);
        out.extend(body);
        out
    }

    fn tag(frames: &[u8]) -> Vec<u8> {
        let mut tag = b"ID3\x03\x00\x00".to_vec();
        tag.extend([0, 0, 0, frames.len() as u8]);
        tag.extend(frames);
        tag
    }

    fn playing(tag: &[u8]) -> Option<String> {
        let mut now = String::new();
        now_playing(tag, &mut now).then_some(now)
    }

    #[test]
    fn title_and_artist_are_read_from_their_frames() {
        let mut frames = frame(*b"TIT2", b"\0Song");
        frames.extend(frame(*b"TPE1", b"\x01\xff\xfeB\0a\0n\0d\0"));
        assert_eq!(playing(&tag(&frames)).as_deref(), Some("Band - Song"));
    }

    #[test]
    fn one_of_the_two_stands_alone() {
        let title = frame(*b"TIT2", b"\0 Song \0\0");
        assert_eq!(playing(&tag(&title)).as_deref(), Some("Song"));
        let mut artist = frame(*b"TPE1", b"\0Band");
        artist.extend(frame(*b"TIT2", b"\0  "));
        assert_eq!(playing(&tag(&artist)).as_deref(), Some("Band"));
        assert_eq!(playing(&tag(&frame(*b"TIT2", b"\0"))), None);
    }

    #[test]
    fn other_data_is_not_a_tag() {
        assert_eq!(playing(b"not an id3 tag"), None);
    }

    #[test]
    fn a_tag_fits_the_room_its_bytes_ask_for() {
        let mut frames = frame(*b"TPE1", &[0xff; 40]);
        frames.extend(frame(*b"TIT2", &[0xff; 40]));
        let sent = tag(&frames);
        let mut now = String::with_capacity(text_room(sent.len()));
        let room = now.capacity();
        assert!(now_playing(&sent, &mut now));
        assert_eq!(now.capacity(), room);
    }
}
