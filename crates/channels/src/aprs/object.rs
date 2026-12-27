use super::{AprsObject, TIMESTAMP_LEN, latin1};

const OBJECT_NAME_LEN: usize = 9;
const ITEM_NAME_LEN: std::ops::RangeInclusive<usize> = 3..=OBJECT_NAME_LEN;

/// The object after `;`, and its position report past the timestamp.
pub(super) fn object(body: &[u8]) -> Option<(AprsObject, &[u8])> {
    let (name, rest) = body.split_at_checked(OBJECT_NAME_LEN)?;
    let (&state, rest) = rest.split_first()?;
    marker(name, state, b'*', rest.get(TIMESTAMP_LEN..)?)
}

/// The item after `)`, and its position report.
pub(super) fn item(body: &[u8]) -> Option<(AprsObject, &[u8])> {
    let at = body
        .iter()
        .take(OBJECT_NAME_LEN + 1)
        .position(|b| matches!(b, b'!' | b'_'))
        .filter(|at| ITEM_NAME_LEN.contains(at))?;
    let (name, rest) = body.split_at_checked(at)?;
    let (&state, position) = rest.split_first()?;
    marker(name, state, b'!', position)
}

fn marker<'a>(
    name: &[u8],
    state: u8,
    live: u8,
    position: &'a [u8],
) -> Option<(AprsObject, &'a [u8])> {
    let killed = match state {
        b'_' => true,
        state if state == live => false,
        _ => return None,
    };
    let printable = name.iter().all(|b| (b' '..=b'~').contains(b));
    let name = latin1(name).trim().to_owned();
    (printable && !name.is_empty()).then_some((AprsObject { name, killed }, position))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(found: Option<(AprsObject, &[u8])>) -> Option<(String, bool)> {
        found.map(|(object, _)| (object.name, object.killed))
    }

    #[test]
    fn item_names_run_from_three_to_nine_bytes() {
        assert_eq!(named(item(b"AB!pos")), None);
        assert_eq!(named(item(b"ABC!pos")), Some(("ABC".to_owned(), false)));
        assert_eq!(
            named(item(b"ABCDEFGHI_pos")),
            Some(("ABCDEFGHI".to_owned(), true))
        );
        assert_eq!(named(item(b"ABCDEFGHIJ!pos")), None);
        assert_eq!(named(item(b"ABCDEF")), None);
    }

    #[test]
    fn a_cut_object_is_refused_until_its_timestamp_is_whole() {
        let body = b"LEADER   *092345z4903.50N/07201.75W>";
        for len in 0..=body.len() {
            assert_eq!(object(&body[..len]).is_some(), len >= 17, "{len} bytes");
        }
        let (leader, position) = object(body).expect("an object");
        assert_eq!(leader.name, "LEADER");
        assert_eq!(position, b"4903.50N/07201.75W>");
    }

    #[test]
    fn an_unknown_state_or_an_unprintable_or_empty_name_is_refused() {
        assert_eq!(named(object(b"LEADER   !092345z")), None);
        assert_eq!(named(object(b"LEAD\x07R   *092345z")), None);
        assert_eq!(named(object(b"LEAD\xE4R   *092345z")), None);
        assert_eq!(named(object(b"         *092345z")), None);
        assert_eq!(named(item(b"A\rB!pos")), None);
        assert_eq!(named(item(b"   !pos")), None);
    }
}
