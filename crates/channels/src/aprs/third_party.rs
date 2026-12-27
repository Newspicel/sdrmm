use super::latin1;

const MAX_CALL_LEN: usize = 9;

pub(super) struct ThirdParty<'a> {
    pub source: String,
    pub destination: String,
    pub path: Vec<String>,
    pub info: &'a [u8],
}

/// The packet carried after `}`, `None` when its header does not read.
pub(super) fn third_party(body: &[u8]) -> Option<ThirdParty<'_>> {
    let (header, info) = split_at_byte(body, b':')?;
    let (source, route) = split_at_byte(header, b'>')?;
    let mut hops = route.split(|&b| b == b',');
    Some(ThirdParty {
        source: station(source)?,
        destination: station(hops.next()?)?,
        path: hops.map(hop).collect::<Option<_>>()?,
        info,
    })
}

fn split_at_byte(bytes: &[u8], at: u8) -> Option<(&[u8], &[u8])> {
    let found = bytes.iter().position(|&b| b == at)?;
    Some((bytes.get(..found)?, bytes.get(found + 1..)?))
}

fn station(field: &[u8]) -> Option<String> {
    let named = (1..=MAX_CALL_LEN).contains(&field.len())
        && field
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-');
    named.then(|| latin1(field))
}

fn hop(field: &[u8]) -> Option<String> {
    match field.strip_suffix(b"*") {
        Some(call) => station(call).map(|call| call + "*"),
        None => station(field),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_header_reads_its_stations_and_keeps_the_star() {
        let packet = third_party(b"DL2XYZ-7>APRS,WIDE1-1*,TCPIP:>a:b").expect("a packet");
        assert_eq!(packet.source, "DL2XYZ-7");
        assert_eq!(packet.destination, "APRS");
        assert_eq!(packet.path, ["WIDE1-1*", "TCPIP"]);
        assert_eq!(packet.info, b">a:b");
    }

    #[test]
    fn a_header_that_does_not_read_is_refused() {
        for body in [
            &b""[..],
            b"DL2XYZ-7,APRS:info",
            b"DL2XYZ-7>APRS",
            b">APRS:info",
            b"DL2XYZ-7>:info",
            b"DL2XYZ-7>APRS,:info",
            b"DL2XYZ-7>APRS,*:info",
            b"DL2XYZ-7>APRS,A,,B:info",
            b"DL2XYZ-789>APRS:info",
            b"DL2XYZ-7>APRS,DL2XYZ-789:info",
            b"DL2\xDCYZ>APRS:info",
        ] {
            assert!(third_party(body).is_none(), "{}", latin1(body));
        }
    }
}
